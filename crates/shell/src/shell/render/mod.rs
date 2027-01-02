//! Root workspace, pane, dock, and tab rendering.

mod agent_controls;
mod cli_status;
mod diff_rows;
mod scrollbar;
mod search;
mod shell;
pub(in crate::shell) mod titlebar;
mod widgets;

pub(super) use crate::motion::ViewportHeightLimit;
pub(super) use cli_status::*;
pub(super) use diff_rows::DiffRowsState;
pub(super) use scrollbar::{
    center_list_row, list_scrollbar, reveal_horizontal_interval, scroll_handle_scrollbar,
};
pub(super) use search::*;
pub(super) use widgets::*;

use super::zoom::{zoom_gesture, MERMAID_EXPANDED_PADDING};
use super::*;
use crate::motion::{css_ease, tailwind_ease_out, TweenExt};
use crate::pane_zoom::ZoomCommand;
use gpui::uniform_list;

pub(super) fn project_badge_color(value: &str) -> Option<gpui::Rgba> {
    if let Some(hex) = crate::settings_policy::preset_color(value, p::is_dark()) {
        return Some(gpui::rgb(hex));
    }
    let hex = value.strip_prefix('#').unwrap_or(value);
    (hex.len() == 6)
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
        .map(gpui::rgb)
}

fn tooltip_label_lines(label: &str) -> Vec<SharedString> {
    label
        .split('\n')
        .map(|line| SharedString::from(line.trim_end_matches('\r').to_owned()))
        .collect()
}

/// Width of a tooltip label in the tooltip's own type, used to center the
/// panel on its trigger before the label is laid out.
fn tooltip_label_width(label: &SharedString, window: &Window) -> f32 {
    let mut run = window.text_style().to_run(label.len());
    run.font.weight = gpui::FontWeight::MEDIUM;
    let line = window.text_system().shape_line(
        label.clone(),
        px(ui_core::TOOLTIP_GEOMETRY.font_size),
        &[run],
        None,
    );
    f32::from(line.width)
}

/// The tooltip's arrow: a filled triangle pointing back at the trigger, with
/// the panel's hairline along its two exposed edges.
fn tooltip_arrow(placement: ui_core::TooltipPlacement) -> AnyElement {
    let geometry = ui_core::TOOLTIP_GEOMETRY;
    let points_up = placement.side == ui_core::OverlaySide::Bottom;
    div()
        .absolute()
        .left(px(placement.arrow_x))
        .top(px(placement.arrow_y))
        .w(px(geometry.arrow_width))
        .h(px(geometry.arrow_height))
        .document_child(
            canvas(
                |_bounds, _window, _cx| {},
                move |bounds, _measurement, window, _cx| {
                    let (apex_y, base_y) = if points_up {
                        (bounds.top(), bounds.bottom())
                    } else {
                        (bounds.bottom(), bounds.top())
                    };
                    let apex = gpui::point(bounds.center().x, apex_y);
                    let left = gpui::point(bounds.left(), base_y);
                    let right = gpui::point(bounds.right(), base_y);
                    let mut fill = gpui::PathBuilder::fill();
                    fill.add_polygon(&[left, apex, right], true);
                    if let Ok(path) = fill.build() {
                        window.paint_path(path, p::alpha(0x000000, 0.85));
                    }
                    let mut edges = gpui::PathBuilder::stroke(px(0.75));
                    edges.move_to(left);
                    edges.line_to(apex);
                    edges.line_to(right);
                    if let Ok(path) = edges.build() {
                        window.paint_path(path, p::alpha(0xffffff, 0.25));
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

impl ChroShell {
    pub(super) fn ui_label(&self, en: &'static str, ja: &'static str) -> &'static str {
        match self.locale() {
            Locale::Ja => ja,
            Locale::En => en,
        }
    }

    pub(super) fn render_failure_view(
        &self,
        failure: RenderFailure,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.recovery_surface(
            self.text(T::ErrorBoundaryTitle),
            self.text(T::RecoveryRenderDescription),
            failure.details,
            true,
            false,
            cx,
        )
    }

    pub(super) fn previous_panic_overlay(
        &self,
        report: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.recovery_surface(
            self.text(T::RecoveryPreviousCrashTitle),
            self.text(T::RecoveryPreviousCrashDescription),
            report,
            false,
            true,
            cx,
        )
    }

    pub(super) fn recovery_surface(
        &self,
        title: &'static str,
        description: &'static str,
        details: String,
        retry: bool,
        overlay: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let recurring = self.render_error_count > 1;
        let visible_details = truncate_diagnostic_report(&details, 12_000);
        let copy_details = details.clone();
        let report_location = self.crash_report_location.clone();
        div()
            .id(if overlay {
                "previous-crash-backdrop"
            } else {
                "render-failure-root"
            })
            .when(overlay, |surface| {
                surface.absolute().inset_0().bg(p::backdrop())
            })
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .bg(if overlay { p::backdrop() } else { p::canvas() })
            .text_color(p::text())
            .font(p::ui_font())
            .document_child(
                div()
                    .id("recovery-card")
                    .w_full()
                    .max_w(px(520.0))
                    .max_h(relative(0.86))
                    .flex()
                    .flex_col()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .shadow_md()
                    .p(px(20.0))
                    .document_child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .document_child(title),
                    )
                    .document_child(
                        div()
                            .mt(px(8.0))
                            .text_size(px(13.0))
                            .line_height(px(19.0))
                            .text_color(p::muted())
                            .document_child(description),
                    )
                    .when(recurring, |card| {
                        card.document_child(
                            div()
                                .mt(px(8.0))
                                .text_size(px(12.0))
                                .text_color(p::deleted())
                                .document_child(self.text(T::ErrorBoundaryRecurring)),
                        )
                    })
                    .document_child(
                        div()
                            .id("recovery-details")
                            .mt(px(16.0))
                            .min_h(px(80.0))
                            .max_h(px(192.0))
                            .overflow_scroll()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::canvas())
                            .p(px(10.0))
                            .font_family(p::MONO_FONT)
                            .text_size(px(10.5))
                            .line_height(px(15.0))
                            .text_color(p::muted())
                            .whitespace_nowrap()
                            .document_child(visible_details),
                    )
                    .when_some(report_location, |card, location| {
                        card.document_child(
                            div()
                                .mt(px(7.0))
                                .text_size(px(10.0))
                                .text_color(p::muted())
                                .document_child(
                                    self.text_with(
                                        T::RecoveryDiagnosticCopy,
                                        &[("path", &location)],
                                    ),
                                ),
                        )
                    })
                    .document_child(
                        div()
                            .mt(px(18.0))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .when(retry, |actions| {
                                actions.document_child(recovery_button(
                                    "recovery-retry",
                                    self.text(T::ErrorBoundaryRetry),
                                    true,
                                    cx.surface_listener(|shell, _event, _window, cx| {
                                        shell.render_failure = None;
                                        cx.notify();
                                    }),
                                ))
                            })
                            .when(overlay, |actions| {
                                actions.document_child(recovery_button(
                                    "recovery-continue",
                                    self.text(T::RecoveryContinue),
                                    true,
                                    cx.surface_listener(|shell, _event, _window, cx| {
                                        shell.previous_panic_report = None;
                                        cx.notify();
                                    }),
                                ))
                            })
                            .document_child(recovery_button(
                                "recovery-home",
                                self.text(T::ErrorBoundaryGoHome),
                                false,
                                cx.surface_listener(|shell, _event, _window, cx| {
                                    shell.render_failure = None;
                                    shell.previous_panic_report = None;
                                    shell.show_project_overview(cx);
                                    shell.session_ui.active_task = None;
                                    shell.persist_workspace_ui();
                                    cx.notify();
                                }),
                            ))
                            .document_child(recovery_button(
                                "recovery-reload",
                                self.text(T::ErrorBoundaryReload),
                                false,
                                |_event, _window, cx| cx.restart(),
                            ))
                            .document_child(div().flex_1())
                            .document_child(recovery_button(
                                "recovery-export-diagnostics",
                                self.text(T::RecoveryExportDiagnostics),
                                false,
                                cx.surface_listener(|shell, _event, _window, cx| {
                                    shell.export_runtime_diagnostic_bundle(cx);
                                }),
                            ))
                            .document_child(recovery_button(
                                "recovery-copy",
                                self.text(T::CopyMessage),
                                false,
                                move |_event, _window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_details.clone(),
                                    ));
                                },
                            )),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn effective_dark(&self, window: &Window) -> bool {
        match self.settings_state.app_settings.appearance.theme {
            ui_core::ThemeMode::Light => false,
            ui_core::ThemeMode::Dark => true,
            ui_core::ThemeMode::System => matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        }
    }

    pub(super) fn mermaid_expanded_overlay(
        &self,
        expanded: ExpandedMermaidState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let close_shell = cx.weak_entity();
        let close_button_shell = cx.weak_entity();
        let image = Arc::new(GpuiImage::from_bytes(
            ImageFormat::Svg,
            expanded.diagram.svg.into_bytes(),
        ));
        div()
            .id("mermaid-expanded-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(28.0))
            .bg(p::backdrop())
            .on_click(move |_event, _window, cx| {
                let _ = close_shell.update(cx, |shell, cx| {
                    shell.conversation_views.expanded_mermaid = None;
                    cx.notify();
                });
            })
            .document_child(
                div()
                    .id(SharedString::from(format!(
                        "mermaid-expanded-{}",
                        expanded.identity
                    )))
                    .w_full()
                    .h_full()
                    .max_w(px(1120.0))
                    .max_h(px(820.0))
                    .flex()
                    .flex_col()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .overflow_hidden()
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .document_child(
                        div()
                            .h(px(42.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(12.0))
                            .border_b_1()
                            .border_color(p::card_border())
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .document_child("Mermaid")
                            .document_child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .document_child(self.mermaid_zoom_button(
                                        "mermaid-zoom-out",
                                        "−",
                                        ZoomCommand::Out,
                                        expanded.scale,
                                        cx,
                                    ))
                                    .document_child(
                                        div()
                                            .id("mermaid-zoom-level")
                                            .w(px(48.0))
                                            .text_center()
                                            .text_size(px(10.5))
                                            .text_color(p::muted())
                                            .child(crate::pane_zoom::percent_label(expanded.scale)),
                                    )
                                    .document_child(self.mermaid_zoom_button(
                                        "mermaid-zoom-in",
                                        "+",
                                        ZoomCommand::In,
                                        expanded.scale,
                                        cx,
                                    ))
                                    .document_child(
                                        self.mermaid_zoom_button(
                                            "mermaid-zoom-reset",
                                            self.locale()
                                                .text(ui_core::i18n::MessageKey::MediaViewerReset),
                                            ZoomCommand::Reset,
                                            expanded.scale,
                                            cx,
                                        ),
                                    )
                                    .document_child(div().w(px(6.0)))
                                    .document_child(
                                        div()
                                            .id("close-mermaid-expanded")
                                            .size(px(26.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(5.0))
                                            .cursor_pointer()
                                            .hover(|style| style.bg(p::hover()))
                                            .on_click(move |_event, _window, cx| {
                                                cx.stop_propagation();
                                                let _ =
                                                    close_button_shell.update(cx, |shell, cx| {
                                                        shell.conversation_views.expanded_mermaid =
                                                            None;
                                                        cx.notify();
                                                    });
                                            })
                                            .document_child(icon("x", 15.0, p::muted())),
                                    ),
                            ),
                    )
                    .document_child(
                        div()
                            .id("mermaid-expanded-scroll")
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .track_scroll(&expanded.scroll)
                            .horizontal_scroll()
                            .overflow_y_scroll()
                            .p(px(MERMAID_EXPANDED_PADDING))
                            .child({
                                let shell = cx.weak_entity();
                                zoom_gesture(
                                    expanded.scroll.clone(),
                                    move |factor, position, cx| {
                                        let _ = shell.update(cx, |shell, cx| {
                                            shell.pinch_expanded_mermaid(factor, position, cx);
                                        });
                                    },
                                )
                            })
                            .document_child(
                                crate::user_images::user_img(image)
                                    .flex_none()
                                    .w(px(expanded.diagram.width.max(260.0) * expanded.scale))
                                    .h(px(expanded.diagram.height.max(160.0) * expanded.scale))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// A zoom control in the expanded diagram's header. A button whose step
    /// cannot move the scale is disabled.
    fn mermaid_zoom_button(
        &self,
        id: &'static str,
        label: &'static str,
        command: ZoomCommand,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let disabled = crate::pane_zoom::at_limit(crate::pane_zoom::MERMAID_ZOOM, scale, command);
        div()
            .id(id)
            .h(px(26.0))
            .min_w(px(26.0))
            .px(px(7.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .text_size(px(10.5))
            .text_color(if disabled { p::chevron() } else { p::muted() })
            .when(!disabled, |button| {
                button
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()).text_color(p::text()))
                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                        cx.stop_propagation();
                        shell.zoom_expanded_mermaid(command, cx);
                    }))
            })
            .child(label)
            .into_any_element()
    }

    pub(super) fn set_theme(
        &mut self,
        theme: ui_core::ThemeMode,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_state.settings_menu_open = None;
        let backend_theme = match theme {
            ui_core::ThemeMode::System => backend_protocol::AppTheme::System,
            ui_core::ThemeMode::Light => backend_protocol::AppTheme::Light,
            ui_core::ThemeMode::Dark => backend_protocol::AppTheme::Dark,
        };
        if self.settings_state.app_settings.appearance.theme == theme
            && self
                .settings
                .read(cx)
                .appearance()
                .current()
                .is_some_and(|appearance| appearance.theme == backend_theme)
        {
            return;
        }
        if !self.api.request_appearance_config_update(
            backend_protocol::UpdateAppearanceConfigRequest {
                accent: None,
                theme: Some(backend_theme),
            },
        ) {
            return;
        }
        self.settings_state.app_settings.appearance.theme = theme;
        let dark = self.effective_dark(window);
        p::apply_appearance(dark, cx);
        cx.notify();
    }

    pub(super) fn step_editor_font_size(&mut self, direction: isize, cx: &mut Context<Self>) {
        let current = self
            .settings
            .read(cx)
            .editor()
            .current()
            .cloned()
            .unwrap_or_default();
        let next = adjacent_editor_font_size(current.font_size, direction);
        if next == current.font_size {
            return;
        }
        let request = UpdateEditorConfigRequest {
            font_size: Some(next),
            ..UpdateEditorConfigRequest::default()
        };
        if self.api.request_editor_config_update(request) {
            cx.notify();
        }
    }

    pub(super) fn step_editor_line_height(&mut self, direction: isize, cx: &mut Context<Self>) {
        let current = self
            .settings
            .read(cx)
            .editor()
            .current()
            .cloned()
            .unwrap_or_default();
        let next = adjacent_editor_line_height(current.line_height, direction);
        if (next - current.line_height).abs() < f32::EPSILON {
            return;
        }
        let request = UpdateEditorConfigRequest {
            line_height: Some(next),
            ..UpdateEditorConfigRequest::default()
        };
        if self.api.request_editor_config_update(request) {
            cx.notify();
        }
    }

    pub(super) fn set_editor_font_size(&mut self, font_size: u8, cx: &mut Context<Self>) {
        self.settings_state.settings_menu_open = None;
        if !EDITOR_FONT_SIZES.contains(&font_size) {
            return;
        }
        let current = self
            .settings
            .read(cx)
            .editor()
            .current()
            .cloned()
            .unwrap_or_default();
        if current.font_size == font_size {
            cx.notify();
            return;
        }
        if self
            .api
            .request_editor_config_update(UpdateEditorConfigRequest {
                font_size: Some(font_size),
                ..UpdateEditorConfigRequest::default()
            })
        {
            cx.notify();
        }
    }

    pub(super) fn set_editor_line_height(&mut self, line_height: f32, cx: &mut Context<Self>) {
        self.settings_state.settings_menu_open = None;
        if !EDITOR_LINE_HEIGHTS
            .iter()
            .any(|candidate| (*candidate - line_height).abs() < f32::EPSILON)
        {
            return;
        }
        let current = self
            .settings
            .read(cx)
            .editor()
            .current()
            .cloned()
            .unwrap_or_default();
        if (current.line_height - line_height).abs() < f32::EPSILON {
            cx.notify();
            return;
        }
        if self
            .api
            .request_editor_config_update(UpdateEditorConfigRequest {
                line_height: Some(line_height),
                ..UpdateEditorConfigRequest::default()
            })
        {
            cx.notify();
        }
    }

    pub(super) fn set_preferences_language(
        &mut self,
        language: backend_protocol::LanguagePreference,
        cx: &mut Context<Self>,
    ) {
        self.settings_state.settings_menu_open = None;
        let Some(current) = self.settings.read(cx).preferences().current().cloned() else {
            cx.notify();
            return;
        };
        if current.language == language {
            cx.notify();
            return;
        }
        if self
            .api
            .request_preferences_update(backend_protocol::UpdatePreferencesRequest {
                language,
                show_hidden_entries: None,
            })
        {
            cx.notify();
        }
    }

    pub(super) fn toggle_show_hidden_entries(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.settings.read(cx).preferences().current().cloned() else {
            return;
        };
        if self
            .api
            .request_preferences_update(backend_protocol::UpdatePreferencesRequest {
                language: current.language,
                show_hidden_entries: Some(!current.show_hidden_entries),
            })
        {
            cx.notify();
        }
    }

    pub(super) fn toggle_notifications_enabled(&mut self, cx: &mut Context<Self>) {
        let current = self
            .settings
            .read(cx)
            .notifications()
            .current()
            .cloned()
            .unwrap_or_default();
        if self
            .api
            .request_notification_config_update(UpdateNotificationConfigRequest {
                enabled: Some(!current.enabled),
                on_task_complete: None,
                on_input_needed: None,
            })
        {
            cx.notify();
        }
    }

    pub(super) fn toggle_notifications_on_task_complete(&mut self, cx: &mut Context<Self>) {
        let current = self
            .settings
            .read(cx)
            .notifications()
            .current()
            .cloned()
            .unwrap_or_default();
        if !current.enabled {
            return;
        }
        if self
            .api
            .request_notification_config_update(UpdateNotificationConfigRequest {
                enabled: None,
                on_task_complete: Some(!current.on_task_complete),
                on_input_needed: None,
            })
        {
            cx.notify();
        }
    }

    pub(super) fn toggle_notifications_on_input_needed(&mut self, cx: &mut Context<Self>) {
        let current = self
            .settings
            .read(cx)
            .notifications()
            .current()
            .cloned()
            .unwrap_or_default();
        if !current.enabled {
            return;
        }
        if self
            .api
            .request_notification_config_update(UpdateNotificationConfigRequest {
                enabled: None,
                on_task_complete: None,
                on_input_needed: Some(!current.on_input_needed),
            })
        {
            cx.notify();
        }
    }

    pub(super) fn tooltip_overlay(
        &self,
        text: String,
        anchor: Bounds<Pixels>,
        window: &Window,
    ) -> AnyElement {
        let geometry = ui_core::TOOLTIP_GEOMETRY;
        let header_tooltip = titlebar::tooltip_arrow_offset(
            self.is_edge(),
            f32::from(anchor.top()),
            f32::from(anchor.size.height),
        ) > 0.0;
        let edge_hint = header_tooltip && text == self.text(T::SwitchToEdge);
        let lines = tooltip_label_lines(&text);
        let viewport = window.viewport_size();
        // A label wider than the window is the only case that ever wraps up
        // against the panel's own limit; the baseline never sets one.
        let widest = f32::from(viewport.width);
        let label_room = (widest - 2.0 * (geometry.padding_x + geometry.border)).max(0.0);
        let label_width = lines
            .iter()
            .map(|line| {
                if header_tooltip {
                    titlebar::tooltip_width(line, window)
                } else {
                    tooltip_label_width(line, window)
                }
            })
            .fold(0.0, f32::max);
        let width =
            geometry.width_for((label_width + if edge_hint { 60.0 } else { 0.0 }).min(label_room));
        let height =
            geometry.height() + geometry.line_height * lines.len().saturating_sub(1) as f32;
        let mut placement = ui_core::place_tooltip(
            ui_core::OverlayRect {
                x: 0.0,
                y: 0.0,
                width: f32::from(viewport.width),
                height: f32::from(viewport.height),
            },
            ui_core::OverlayRect {
                x: f32::from(anchor.origin.x),
                y: f32::from(anchor.origin.y),
                width: f32::from(anchor.size.width),
                height: f32::from(anchor.size.height),
            },
            width,
            height,
        );
        let arrow_offset = titlebar::tooltip_arrow_offset(
            self.is_edge(),
            f32::from(anchor.top()),
            f32::from(anchor.size.height),
        );
        placement.y += if placement.side == ui_core::OverlaySide::Bottom {
            arrow_offset
        } else {
            -arrow_offset
        };
        if edge_hint {
            placement.x = titlebar::edge_tooltip_x(
                f32::from(anchor.right()),
                width,
                f32::from(viewport.width),
            );
            placement.arrow_x =
                (f32::from(anchor.center().x) - placement.x - geometry.arrow_width / 2.0).clamp(
                    geometry.radius,
                    width - geometry.radius - geometry.arrow_width,
                );
        }
        // The panel enters with the baseline's fade and its 4px slide away from
        // the trigger. The accompanying 95% zoom has no GPUI equivalent.
        let slide = if placement.side == ui_core::OverlaySide::Top {
            geometry.enter_slide
        } else {
            -geometry.enter_slide
        };
        div()
            .absolute()
            .left(px(placement.x))
            .top(px(placement.y))
            .document_child(
                div()
                    .max_w(px(widest))
                    .when(header_tooltip, |d| d.w(px(width)))
                    .px(px(geometry.padding_x))
                    .py(px(geometry.padding_y))
                    .rounded(px(geometry.radius))
                    .border_1()
                    .border_color(p::alpha(0xffffff, 0.2))
                    .bg(p::alpha(0x000000, 0.85))
                    .text_size(px(geometry.font_size))
                    .line_height(px(geometry.line_height))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p::hex(0xffffff))
                    .flex()
                    .when(!edge_hint, |d| d.flex_col())
                    .when(edge_hint, |d| d.items_center().gap(px(8.0)))
                    .children(lines.into_iter().map(|line| {
                        if header_tooltip {
                            titlebar::tooltip_label(line, window)
                        } else {
                            div().truncate().document_child(line).into_any_element()
                        }
                    }))
                    .when(edge_hint, |d| {
                        d.child(div().flex().items_center().gap(px(2.0)).children(
                            ["⌥", "⌘", "E"].into_iter().map(|key| {
                                div()
                                    .h(px(16.0))
                                    .min_w(px(16.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .text_size(px(10.0))
                                    .line_height(px(10.0))
                                    .opacity(0.6)
                                    .child(key)
                            }),
                        ))
                    }),
            )
            .document_child(tooltip_arrow(placement))
            .tooltip_motion(slide)
    }

    pub(super) fn toast_overlay(&self, toast: ShellToast, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("global-toast")
            .group("toast")
            .absolute()
            .right(px(16.0))
            .bottom(px(16.0))
            .max_w(px(384.0))
            .min_w(px(180.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(p::alpha(0xffffff, 0.12))
            .bg(p::hex(0x050505))
            .shadow_md()
            .text_size(px(12.0))
            .text_color(p::hex(0xffffff))
            .document_child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .document_child(toast.title)
                    .when_some(toast.description, |body, description| {
                        body.child(div().text_color(p::alpha(0xffffff, 0.8)).child(description))
                    }),
            )
            .when_some(toast.action, |toast, action| {
                toast.child(
                    div()
                        .id("global-toast-action")
                        .track_focus(&self.header_focus_handle("toast-action".into(), cx))
                        .focus_visible(|style| {
                            style.outline(gpui::Outline {
                                color: p::hex(0xffffff).into(),
                                width: px(1.0),
                                offset: px(1.0),
                            })
                        })
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .hover(|style| style.bg(p::alpha(0xffffff, 0.12)))
                        .child(action.label.clone())
                        .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                            shell.activate_toast_action(action.clone(), cx)
                        })),
                )
            })
            .document_child(
                div()
                    .id("global-toast-close")
                    .opacity(0.0)
                    .group_hover("toast", |style| style.opacity(1.0))
                    .size(px(18.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_color(p::alpha(0xffffff, 0.6))
                    .hover(|style| style.bg(p::alpha(0xffffff, 0.12)))
                    .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.toast_generation = shell.toast_generation.wrapping_add(1);
                        shell.toast = None;
                        cx.notify();
                    }))
                    .document_child(icon("x", 12.0, p::hex(0xffffff))),
            )
            .toast_motion()
    }

    pub(super) fn sidebar_session_preview(
        &self,
        task_id: TaskId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(task) = self.sessions.read(cx).display_task(task_id) else {
            return div().into_any_element();
        };
        let preview = self
            .sessions
            .read(cx)
            .task_previews()
            .get(&task_id)
            .map(|preview| preview.state.clone());
        let state = preview.as_ref();
        let turns = match state {
            Some(TaskPreviewState::Ready(content)) if content.turns.len() > 1 => {
                Some(content.turns.as_slice())
            }
            _ => None,
        };
        let viewport = window.viewport_size();
        let warming = matches!(state, None | Some(TaskPreviewState::Loading));
        let desired_width =
            crate::workspace_shell::preview_width(warming, turns.map_or(0, <[_]>::len));
        let width = desired_width.min((f32::from(viewport.width) - 24.0).max(240.0));
        let position = session_preview_position(
            self.sidebar_preview_anchor,
            width,
            SessionPreviewBounds {
                width: f32::from(viewport.width),
                height: f32::from(viewport.height),
                list_right: PANE_GAP + self.workspace.chrome.left_dock.width,
            },
        );
        let max_height = position.max_height;
        let relative = backend_protocol::relative_time(task.updated_at, self.utc_now());
        let latest_session_id = turns.and_then(|turns| turns.first().map(|turn| turn.session_id));
        let selected_session_id = self
            .sidebar_preview_selected_session
            .filter(|selected| {
                turns.is_some_and(|turns| turns.iter().any(|turn| turn.session_id == *selected))
            })
            .or(latest_session_id);
        let selected_is_latest =
            selected_session_id.is_none() || selected_session_id == latest_session_id;

        let selected_turn = selected_session_id.and_then(|session_id| {
            self.sessions
                .read(cx)
                .task_session_previews()
                .get(&(task_id, session_id))
                .cloned()
        });
        let mut render_exchange =
            |exchange: &backend_protocol::TaskLastMessageResponse,
             pending_question: Option<&String>| {
                if exchange.user.is_none()
                    && exchange.assistant.is_none()
                    && pending_question.is_none()
                {
                    return preview_message(self.text(
                        crate::settings_policy::session_preview_copy(
                            crate::settings_policy::PreviewCopyState::Empty,
                        ),
                    ));
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .when_some(exchange.user.clone(), |column, user| {
                        column.child(self.preview_user_message(task_id, &user, cx))
                    })
                    .when(exchange.assistant.is_none(), |column| {
                        column.child(preview_message(self.text(
                            crate::settings_policy::session_preview_copy(
                                crate::settings_policy::PreviewCopyState::Empty,
                            ),
                        )))
                    })
                    .when_some(pending_question.cloned(), |column, question| {
                        column.document_child(
                            div()
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(p::card_border())
                                .px(px(12.0))
                                .py(px(8.0))
                                .document_child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p::muted())
                                        .document_child(self.text(T::SessionPreviewAwaitingInput)),
                                )
                                .document_child(div().mt(px(4.0)).document_child(question)),
                        )
                    })
                    .when_some(exchange.assistant.clone(), |column, assistant| {
                        column.document_child(
                            div()
                                .relative()
                                .min_h_0()
                                .document_child(
                                    div()
                                        .id("sidebar-preview-reply-scroll")
                                        .max_h(px((max_height - 180.0).max(100.0)))
                                        .overflow_y_scroll()
                                        .px(px(4.0))
                                        .pb(px(16.0))
                                        .on_scroll(|_event, _window, cx| cx.stop_propagation())
                                        .line_height(px(19.0))
                                        .child(self.markdown_body_for_task(
                                            TabId(uuid::Uuid::from_u128(0x70726576696577)),
                                            task_id,
                                            &assistant,
                                            cx,
                                        )),
                                )
                                .document_child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .left_0()
                                        .right_0()
                                        .h(px(40.0))
                                        .bg(gpui::linear_gradient(
                                            180.0,
                                            gpui::linear_color_stop(
                                                {
                                                    let mut color = p::card_bg();
                                                    color.a = 0.0;
                                                    color
                                                },
                                                0.0,
                                            ),
                                            gpui::linear_color_stop(p::card_bg(), 1.0),
                                        )),
                                ),
                        )
                    })
                    .into_any_element()
            };

        let previous_exchange = self.sidebar_preview_last_exchange.borrow().clone();
        let body = match state {
            Some(TaskPreviewState::Failed) => {
                preview_message(self.text(crate::settings_policy::session_preview_copy(
                    crate::settings_policy::PreviewCopyState::Failed,
                )))
            }
            None | Some(TaskPreviewState::Loading) if previous_exchange.is_some() => {
                render_exchange(previous_exchange.as_ref().unwrap(), None)
            }
            None | Some(TaskPreviewState::Loading) => div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_color(p::muted())
                .document_child(crate::icons::spinner(14.0, p::muted()))
                .document_child(self.text(crate::settings_policy::session_preview_copy(
                    crate::settings_policy::PreviewCopyState::Loading,
                )))
                .into_any_element(),
            Some(TaskPreviewState::Ready(content)) if selected_is_latest => {
                self.sidebar_preview_last_exchange
                    .replace(Some(content.exchange.clone()));
                render_exchange(&content.exchange, content.pending_question.as_ref())
            }
            Some(TaskPreviewState::Ready(_)) => match selected_turn.as_ref() {
                Some(TaskSessionPreviewState::Ready(exchange)) => {
                    self.sidebar_preview_last_exchange
                        .replace(Some(exchange.clone()));
                    render_exchange(exchange, None)
                }
                Some(TaskSessionPreviewState::Failed) => {
                    preview_message(self.text(crate::settings_policy::session_preview_copy(
                        crate::settings_policy::PreviewCopyState::Failed,
                    )))
                }
                None | Some(TaskSessionPreviewState::Loading) if previous_exchange.is_some() => {
                    render_exchange(previous_exchange.as_ref().unwrap(), None)
                }
                None | Some(TaskSessionPreviewState::Loading) => div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_color(p::muted())
                    .document_child(crate::icons::spinner(14.0, p::muted()))
                    .document_child(self.text(crate::settings_policy::session_preview_copy(
                        crate::settings_policy::PreviewCopyState::Loading,
                    )))
                    .into_any_element(),
            },
        };
        let provenance = task
            .forked_from_title
            .as_ref()
            .map(|title| self.text_with(T::ForkedFrom, &[("title", title)]))
            .or_else(|| {
                task.delegated_from_title
                    .as_ref()
                    .map(|title| self.text_with(T::DelegatedFrom, &[("title", title)]))
            });
        let rail = turns
            .map(|turns| {
                div()
                    .id("sidebar-session-preview-history")
                    .w(px(172.0))
                    .min_w(px(172.0))
                    .min_h_0()
                    .overflow_y_scroll()
                    .border_r_1()
                    .border_color(p::card_border())
                    .p(px(6.0))
                    .on_scroll(|_event, _window, cx| cx.stop_propagation())
                    .children(turns.iter().map(|turn| {
                        let session_id = turn.session_id;
                        let selected = selected_session_id == Some(session_id);
                        let hover_shell = cx.weak_entity();
                        let click_shell = cx.weak_entity();
                        div()
                            .id(SharedString::from(format!(
                                "sidebar-preview-turn-{session_id}"
                            )))
                            .h(px(30.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .rounded(px(5.0))
                            .px(px(7.0))
                            .text_size(px(10.5))
                            .text_color(if selected { p::text() } else { p::muted() })
                            .when(selected, |row| row.bg(p::hover()))
                            .hover(|style| style.bg(p::hover()).text_color(p::text()))
                            .on_hover(move |hovered, _window, cx| {
                                let _ = hover_shell.update(cx, |shell, cx| {
                                    shell.sidebar_preview_turn_hover(
                                        task_id, session_id, *hovered, cx,
                                    );
                                });
                            })
                            .on_click(move |event: &ClickEvent, _window, cx| {
                                if event.standard_click() {
                                    cx.stop_propagation();
                                    let _ = click_shell.update(cx, |shell, cx| {
                                        shell.select_sidebar_preview_turn(task_id, session_id, cx);
                                    });
                                }
                            })
                            .document_child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    // The prompt arrives with its line breaks, and the
                                    // row is one line tall.
                                    .document_child(ui_core::collapse_whitespace(&turn.user)),
                            )
                            .document_child(
                                div()
                                    .flex_none()
                                    .text_size(px(9.0))
                                    .text_color(p::muted())
                                    .document_child(backend_protocol::relative_time(
                                        turn.created_at,
                                        self.utc_now(),
                                    )),
                            )
                    }))
                    .into_any_element()
            })
            .or_else(|| {
                warming.then(|| {
                    div()
                        .w(px(172.0))
                        .h_full()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_r_1()
                        .border_color(p::card_border())
                        .document_child(crate::icons::spinner(14.0, p::muted()))
                        .into_any_element()
                })
            });

        let panel = div()
            .id("sidebar-session-preview")
            .occlude()
            .absolute()
            .w(px(width))
            .max_h(px(max_height))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(12.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .text_size(px(12.0))
            .line_height(px(18.0))
            .on_hover(cx.surface_listener(|shell, hovered: &bool, _window, cx| {
                shell.sidebar_preview_panel_hover(*hovered, cx);
            }))
            .document_child(
                div()
                    .flex_none()
                    .px(px(12.0))
                    .pt(px(10.0))
                    .pb(px(8.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .document_child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when_some(
                                agent_logo(task.last_executor.as_deref(), 14.0, p::icon_fg()),
                                |row, logo| row.document_child(logo),
                            )
                            .document_child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_size(px(12.5))
                                    .document_child(task.title.clone()),
                            )
                            .document_child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.0))
                                    .text_color(p::muted())
                                    .document_child(relative),
                            ),
                    )
                    .when_some(provenance, |header, provenance| {
                        header.document_child(
                            div()
                                .mt(px(2.0))
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(p::muted())
                                .document_child(provenance),
                        )
                    }),
            )
            .document_child(
                div()
                    .min_h_0()
                    .max_h(px(max_height - 54.0))
                    .flex()
                    .when_some(rail, |content, rail| content.document_child(rail))
                    .document_child(
                        div()
                            .id("sidebar-session-preview-scroll")
                            .min_w_0()
                            .flex_1()
                            .overflow_y_scroll()
                            .on_scroll(|_event, _window, cx| cx.stop_propagation())
                            .px(px(12.0))
                            .py(px(10.0))
                            .document_child(body),
                    ),
            );
        let motion = crate::motion::Motion::new(180, css_ease);
        match position.edge {
            SessionPreviewEdge::Top(top) => panel
                .tween_values(
                    "sidebar-preview-position",
                    [position.left, top],
                    motion,
                    |panel, [left, top]| panel.left(px(left)).top(px(top)),
                )
                .into_any_element(),
            SessionPreviewEdge::Bottom(bottom) => panel
                .tween_values(
                    "sidebar-preview-position-above",
                    [position.left, bottom],
                    motion,
                    |panel, [left, bottom]| panel.left(px(left)).bottom(px(bottom)),
                )
                .into_any_element(),
        }
    }

    pub(super) fn archive_popover(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(list) = &self.archive_list else {
            return div().into_any_element();
        };
        let tasks = list.rows();
        let viewport = window.viewport_size();
        let width = 250.0;
        let height = 400.0_f32.min((f32::from(viewport.height) - 24.0).max(180.0));
        let left = (PANE_GAP + self.workspace.chrome.left_dock.width + 8.0)
            .min((f32::from(viewport.width) - width - 12.0).max(12.0));
        let top = (f32::from(self.archive_popover_anchor_y) - height + 18.0)
            .min(f32::from(viewport.height) - height - 12.0)
            .max(12.0);
        let empty_state = tasks.is_empty().then(|| {
            if list.is_pending() {
                ("archive", self.text(T::SessionListLoading))
            } else if list.error().is_some() {
                ("circle-alert", self.text(T::ArchivedSessionsLoadFailed))
            } else {
                ("archive", self.text(T::ArchivedSessionsEmpty))
            }
        });
        let body = match empty_state {
            Some((glyph, message)) => div()
                .flex_1()
                .min_h_0()
                .py(px(4.0))
                .document_child(
                    div()
                        .h_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .pb(px(40.0))
                        .px(px(16.0))
                        .opacity(0.4)
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .document_child(icon(glyph, 24.0, p::muted()))
                        .document_child(message),
                )
                .into_any_element(),
            None => {
                let shell = cx.weak_entity();
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .document_child(
                        uniform_list(
                            "archived-session-list",
                            list.item_count(),
                            move |range, _window, cx| {
                                shell
                                    .update(cx, |shell, cx| {
                                        range
                                            .map(|index| shell.archive_popover_item(index, cx))
                                            .collect::<Vec<_>>()
                                    })
                                    .unwrap_or_else(|_| Vec::new())
                            },
                        )
                        .track_scroll(&self.archive_popover_scroll)
                        .size_full()
                        .py(px(4.0)),
                    )
                    .document_child(
                        scroll_handle_scrollbar(
                            "archived-session-scrollbar",
                            self.archive_popover_scroll.0.borrow().base_handle.clone(),
                        )
                        .auto_hide(Duration::from_millis(600)),
                    )
                    .into_any_element()
            }
        };

        div()
            .id("archive-popover-backdrop")
            // A dismissing click must not also reopen the archive underneath.
            .occlude()
            .absolute()
            .inset_0()
            .on_click(cx.surface_listener(|shell, _event, window, cx| {
                shell.close_archive_popover();
                shell.restore_focus(window, cx);
                cx.notify();
            }))
            .document_child(
                div()
                    .id("archive-popover")
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(width))
                    .h(px(height))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .document_child(
                        div()
                            .flex_none()
                            .border_b_1()
                            .border_color(p::card_border())
                            .px(px(8.0))
                            .py(px(4.0))
                            .document_child(
                                search_header(&self.archive_search_input, cx)
                                    .h(px(28.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .px(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(p::hover())
                                    .document_child(icon("search", 14.0, p::muted()))
                                    .document_child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .document_child(self.archive_search_input.clone()),
                                    ),
                            ),
                    )
                    .document_child(body),
            )
            .popup_motion(PopupSide::Right)
    }

    /// One item of the archive popover's virtual list: a session row, or
    /// the footer after the last one. Built only for the items in view.
    fn archive_popover_item(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(list) = &self.archive_list else {
            return div().into_any_element();
        };
        let Some(task) = list.row(index) else {
            return self.archive_popover_footer(list, cx);
        };
        let task_id = task.id;
        let selected = self.archive_popover_active_index == index;
        let mut subdued = p::muted();
        subdued.a *= 0.6;
        let mut untitled = p::muted();
        untitled.a *= 0.5;
        let button = |action| ArchiveRowButton { index, action };
        let title = div()
            .min_w_0()
            .flex_1()
            .truncate()
            .text_size(px(14.0))
            .line_height(px(17.5));
        let title = if task.title.is_empty() {
            title
                .text_color(untitled)
                .document_child(self.ui_label("Untitled", "無題"))
        } else {
            title.document_child(task.title.clone())
        };
        div()
            .id(("archived-session", index))
            .debug_selector(|| format!("archived-session-{index}"))
            .min_h(px(32.0))
            .mx(px(4.0))
            .px(px(6.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .text_color(if selected { p::text() } else { p::muted() })
            .when(selected, |row| row.bg(p::hover()))
            .hover(|style| style.bg(p::hover()).text_color(p::text()))
            .document_child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .document_child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .document_child(title)
                            .document_child(self.archive_row_button(
                                button(ArchiveRowAction::Restore),
                                task_id,
                                cx,
                            ))
                            .document_child(self.archive_row_button(
                                button(ArchiveRowAction::Delete),
                                task_id,
                                cx,
                            )),
                    )
                    .document_child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .text_size(px(11.0))
                            .text_color(subdued)
                            .document_child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(p::MONO_FONT)
                                    .document_child(archive_list::short_id(task_id)),
                            )
                            .document_child(archive_relative_time(task.updated_at, self.utc_now())),
                    ),
            )
            .into_any_element()
    }

    /// The archive list's last item: load the next page, or retry one that
    /// failed.
    fn archive_popover_footer(
        &self,
        list: &archive_list::ArchiveList,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = if list.is_loading() {
            self.text(T::SessionListLoading).to_string()
        } else if list.error().is_some() {
            self.text(T::ArchivedSessionsLoadFailed).to_string()
        } else {
            self.text_with(
                T::ShowMoreSessions,
                &[("count", &list.remaining().to_string())],
            )
        };
        div()
            .id("archived-session-more")
            .debug_selector(|| "archived-session-more".into())
            .mx(px(4.0))
            .px(px(6.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .text_size(px(12.0))
            .text_color(p::muted())
            .hover(|style| style.bg(p::hover()).text_color(p::text()))
            .on_click(
                cx.surface_listener(|shell, _event, _window, cx| shell.load_more_archived(cx)),
            )
            .document_child(label)
            .into_any_element()
    }

    /// A 12 px icon button on an archived-session row. Muted until the
    /// pointer is over it; pressing eases it to 97%.
    fn archive_row_button(
        &self,
        button: ArchiveRowButton,
        task_id: TaskId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, icon_name, label) = match button.action {
            ArchiveRowAction::Restore => (
                "restore-archived-session",
                "rotate-ccw",
                self.text(T::RestoreButton),
            ),
            ArchiveRowAction::Delete => (
                "delete-archived-session",
                "trash-2",
                self.text(T::DeleteButton),
            ),
        };
        let group = SharedString::from(format!("{id}-{}", button.index));
        let pressed = self.archive_popover_pressed == Some(button);
        let glyph = icon(
            icon_name,
            12.0,
            if pressed { p::text() } else { p::muted() },
        )
        .group_hover(group.clone(), |style| style.text_color(p::text()));
        let glyph = match self
            .archive_popover_press_transition
            .filter(|transition| transition.button == button)
        {
            Some(transition) => glyph
                .with_animation(
                    SharedString::from(format!("{group}-press-{}", transition.generation)),
                    Animation::new(Duration::from_millis(150)).with_easing(tailwind_ease_out),
                    move |mark, progress| {
                        let scale = archive_press_scale(
                            transition.from_scale,
                            transition.to_scale,
                            progress,
                        );
                        mark.with_transformation(Transformation::scale(size(scale, scale)))
                    },
                )
                .into_any_element(),
            None if pressed => glyph
                .with_transformation(Transformation::scale(size(0.97, 0.97)))
                .into_any_element(),
            None => glyph.into_any_element(),
        };
        let release = move |shell: &mut Self,
                            _event: &MouseUpEvent,
                            _window: &mut Window,
                            cx: &mut Context<Self>| {
            shell.set_archive_button_pressed(button, false, cx);
        };
        div()
            .id((id, button.index))
            .debug_selector(move || format!("{id}-{}", button.index))
            .group(group)
            .size(px(12.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .tooltip_text(cx, label, ui_core::MOTION.tooltip_delay)
            .on_mouse_down(
                MouseButton::Left,
                cx.surface_listener(move |shell, _event: &MouseDownEvent, _window, cx| {
                    shell.set_archive_button_pressed(button, true, cx);
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.surface_listener(release))
            .on_mouse_up_out(MouseButton::Left, cx.surface_listener(release))
            .on_click(
                cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                    if !event.standard_click() {
                        return;
                    }
                    cx.stop_propagation();
                    match button.action {
                        ArchiveRowAction::Restore => shell.restore_archived_session(task_id, cx),
                        ArchiveRowAction::Delete => shell.request_session_delete(task_id, cx),
                    }
                }),
            )
            .child(glyph)
            .into_any_element()
    }

    pub(super) fn project_switcher(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let recents = crate::project_history::read(&self.draft_ui_state);
        let mut recent_rows = Vec::new();
        for (index, recent) in recents.iter().enumerate() {
            let path = recent.path.clone();
            let full_path = crate::project_history::normalize_path_for_compare(&path);
            let title = recent
                .project_name
                .clone()
                .unwrap_or_else(|| crate::project_history::folder_label_from_path(&path));
            let selected = self.project_switcher_active_index == index;
            let pending = self.project_open_pending.as_deref() == Some(path.as_str());
            recent_rows.push(
                div()
                    .id(SharedString::from(format!("recent-project-{index}")))
                    .min_h(px(46.0))
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .when(selected, |row| row.bg(p::hover()))
                    .when(pending, |row| row.opacity(0.55))
                    .hover(|style| style.bg(p::hover()))
                    .on_hover(
                        cx.surface_listener(move |shell, hovered: &bool, _window, cx| {
                            if *hovered && shell.project_switcher_active_index != index {
                                shell.project_switcher_active_index = index;
                                cx.notify();
                            }
                        }),
                    )
                    .on_click(
                        cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                shell.project_switcher_active_index = index;
                                shell.request_project_path(path.clone(), cx);
                            }
                        }),
                    )
                    .document_child(if pending {
                        crate::icons::spinner(14.0, p::muted())
                    } else {
                        icon("folder", 14.0, p::muted()).into_any_element()
                    })
                    .document_child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .document_child(
                                div().truncate().text_size(px(12.0)).document_child(title),
                            )
                            .document_child(
                                div()
                                    .truncate()
                                    .text_size(px(10.0))
                                    .text_color(p::muted())
                                    .document_child(full_path),
                            ),
                    )
                    .into_any_element(),
            );
        }
        let new_index = recents.len();
        let new_selected = self.project_switcher_active_index == new_index;

        let viewport = window.viewport_size();
        let placement = place_pointer_overlay(
            f32::from(viewport.width),
            f32::from(viewport.height),
            PANE_GAP + self.workspace.chrome.left_dock.width + 6.0,
            f32::from(self.project_switcher_anchor.y) - 14.0,
            288.0,
            390.0,
        );
        div()
            .id("project-switcher-backdrop")
            .absolute()
            .inset_0()
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.project_switcher_open = false;
                cx.notify();
            }))
            .document_child(
                div()
                    .id("project-switcher")
                    .absolute()
                    // Beside the left panel, level with the button that opened it.
                    .left(px(placement.x))
                    .top(px(placement.y))
                    .w(px(288.0))
                    .max_h(px(390.0))
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .when(recent_rows.is_empty(), |menu| {
                        menu.document_child(
                            div()
                                .px(px(8.0))
                                .py(px(8.0))
                                .text_size(px(11.5))
                                .text_color(p::muted())
                                .document_child(self.ui_label(
                                    "No recent projects",
                                    "最近開いたプロジェクトはありません",
                                )),
                        )
                    })
                    .document_child(
                        div()
                            .id("project-switcher-recents")
                            .max_h(px(300.0))
                            .overflow_y_scroll()
                            .children(recent_rows),
                    )
                    .document_child(
                        div()
                            .h(px(1.0))
                            .mx(px(4.0))
                            .my(px(4.0))
                            .bg(p::card_border()),
                    )
                    .document_child(
                        div()
                            .id("project-switcher-new-workspace")
                            .h(px(32.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .when(new_selected, |row| row.bg(p::hover()))
                            .hover(|style| style.bg(p::hover()))
                            .on_hover(cx.surface_listener(
                                move |shell, hovered: &bool, _window, cx| {
                                    if *hovered && shell.project_switcher_active_index != new_index
                                    {
                                        shell.project_switcher_active_index = new_index;
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_click(cx.surface_listener(
                                move |shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        shell.project_switcher_active_index = new_index;
                                        shell.choose_workspace_folder(cx);
                                    }
                                },
                            ))
                            .document_child(icon("plus", 14.0, p::muted()))
                            .document_child(div().text_size(px(12.0)).document_child(
                                self.ui_label("New workspace", "新しいワークスペース"),
                            )),
                    )
                    .when_some(self.project_open_error.clone(), |menu, error| {
                        menu.document_child(
                            div()
                                .mx(px(6.0))
                                .mt(px(4.0))
                                .rounded(px(5.0))
                                .bg(p::error_bg())
                                .px(px(7.0))
                                .py(px(5.0))
                                .text_size(px(10.5))
                                .text_color(p::error_text())
                                .document_child(error),
                        )
                    }),
            )
            .popup_motion(PopupSide::Bottom)
    }

    pub(super) fn file_tree_context_menu(
        &self,
        menu: FileTreeContextMenu,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let attached = Path::new(&menu.relative_path).is_absolute();
        let read_only = matches!(menu.scope, backend_protocol::WorkspaceScope::Run(_)) || attached;
        let has_selection = !menu.operation_paths.is_empty() && !menu.relative_path.is_empty();
        let selection_count = menu.operation_paths.len().max(1);
        let (move_label, delete_label) =
            crate::files_state::file_tree_selection_labels(self.locale(), selection_count);
        let mut actions = Vec::new();
        if !read_only {
            actions.extend([
                (
                    self.text(T::NewFileMarkdown),
                    "file-text",
                    FileTreeMenuAction::NewFile(NewFileKind::Markdown),
                    false,
                ),
                (
                    self.text(T::NewFileExcalidraw),
                    "pencil",
                    FileTreeMenuAction::NewFile(NewFileKind::Excalidraw),
                    false,
                ),
                (
                    self.text(T::NewFileBase),
                    "list-tree",
                    FileTreeMenuAction::NewFile(NewFileKind::Cbase),
                    false,
                ),
                (
                    self.text(T::NewFolder),
                    "folder",
                    FileTreeMenuAction::NewFolder,
                    false,
                ),
            ]);
            if !has_selection {
                actions.push((
                    self.text(T::AddFolderToProject),
                    "folder",
                    FileTreeMenuAction::AddFolder,
                    false,
                ));
            }
            if has_selection {
                actions.push((
                    move_label.as_str(),
                    "folder",
                    FileTreeMenuAction::Move,
                    false,
                ));
            }
            if has_selection && selection_count == 1 {
                actions.extend([
                    (
                        self.locale().text(M::FileTreeRename),
                        "pencil",
                        FileTreeMenuAction::Rename,
                        false,
                    ),
                    (
                        self.text(T::FileTreeDuplicate),
                        "copy",
                        FileTreeMenuAction::Duplicate,
                        false,
                    ),
                ]);
            }
        }
        actions.extend([
            (
                self.text(T::CopyFullPath),
                "copy",
                FileTreeMenuAction::CopyFullPath,
                false,
            ),
            (
                self.text(T::CopyRelativePath),
                "file-text",
                FileTreeMenuAction::CopyRelativePath,
                false,
            ),
            (
                self.text(T::RevealInFinder),
                "external-link",
                FileTreeMenuAction::Reveal,
                false,
            ),
        ]);
        if !read_only && has_selection {
            actions.push((delete_label.as_str(), "x", FileTreeMenuAction::Delete, true));
        }
        if let backend_protocol::WorkspaceScope::Project(id) = menu.scope {
            if attached
                && self
                    .file_tree_attached_roots
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .any(|root| root.absolute_path == menu.relative_path)
            {
                actions.push((
                    self.text(T::RemoveFolderFromProject),
                    "x",
                    FileTreeMenuAction::RemoveRoot,
                    false,
                ));
            }
        }
        if menu.mode == FileTreeMenuMode::NewFile {
            actions.retain(|(_, _, action, _)| matches!(action, FileTreeMenuAction::NewFile(_)));
        }
        let viewport = window.viewport_size();
        let width = 208.0;
        let height = actions.len() as f32 * 28.0 + 8.0;
        let placement = place_pointer_overlay(
            f32::from(viewport.width),
            f32::from(viewport.height),
            f32::from(menu.position.x),
            f32::from(menu.position.y),
            width,
            height,
        );
        let rows = actions
            .into_iter()
            .map(|(label, icon_name, action, warning)| {
                self.file_tree_menu_item(menu.clone(), label, icon_name, action, warning, cx)
            })
            .collect::<Vec<_>>();
        div()
            .id("file-tree-context-menu-backdrop")
            .absolute()
            .inset_0()
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.file_tree_context_menu = None;
                cx.notify();
            }))
            .document_child(
                div()
                    .id("file-tree-context-menu")
                    .absolute()
                    .left(px(placement.x))
                    .top(px(placement.y))
                    .w(px(width))
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .font(p::workspace_font())
                    .shadow_md()
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .children(rows),
            )
            .popup_motion(if placement.x < f32::from(menu.position.x) {
                PopupSide::Left
            } else {
                PopupSide::Right
            })
    }

    pub(super) fn file_tree_menu_item(
        &self,
        menu: FileTreeContextMenu,
        label: &str,
        icon_name: &'static str,
        action: FileTreeMenuAction,
        warning: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!(
                "file-tree-menu-{}",
                stable_text_hash(label)
            )))
            .h(px(28.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .text_size(px(11.5))
            .text_color(if warning { p::error_text() } else { p::muted() })
            .hover(|style| style.bg(p::hover()).text_color(p::text()))
            .on_click(
                cx.surface_listener(move |shell, event: &ClickEvent, window, cx| {
                    if event.standard_click() {
                        shell.apply_file_tree_menu_action(menu.clone(), action, window, cx);
                    }
                }),
            )
            .document_child(icon(
                icon_name,
                13.0,
                if warning { p::error_text() } else { p::muted() },
            ))
            .document_child(SharedString::from(label.to_owned()))
            .into_any_element()
    }

    /// The transcript's own context menu: the selection commands a read-only
    /// document offers, at the pointer.
    pub(super) fn conversation_context_menu(
        &self,
        menu: ConversationContextMenu,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let actions = [
            (
                self.text(T::CopyMessage),
                "copy",
                ConversationMenuAction::Copy,
                menu.has_selection,
            ),
            (
                self.locale().text(M::ConversationSelectAll),
                "type",
                ConversationMenuAction::SelectAll,
                true,
            ),
        ];
        let viewport = window.viewport_size();
        let width = 176.0;
        let height = actions.len() as f32 * 28.0 + 8.0;
        let placement = place_pointer_overlay(
            f32::from(viewport.width),
            f32::from(viewport.height),
            f32::from(menu.position.x),
            f32::from(menu.position.y),
            width,
            height,
        );
        let rows = actions
            .into_iter()
            .map(|(label, icon_name, action, enabled)| {
                self.conversation_menu_item(label, icon_name, action, enabled, cx)
            })
            .collect::<Vec<_>>();
        let dismiss =
            |shell: &mut Self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>| {
                shell.close_conversation_context_menu(cx);
            };
        div()
            .id("conversation-context-menu-backdrop")
            .absolute()
            .inset_0()
            // Hitboxes are only hidden by an occluding one, so without this the
            // transcript still counts as hovered and the press that should
            // dismiss the menu starts a new selection through it instead.
            .occlude()
            // Dismiss on the press, not the click: a click needs a matching
            // mouse up, and it never answers the right button at all.
            .on_mouse_down(MouseButton::Left, cx.surface_listener(dismiss))
            .on_mouse_down(MouseButton::Right, cx.surface_listener(dismiss))
            .document_child(
                div()
                    .id("conversation-context-menu")
                    .absolute()
                    .left(px(placement.x))
                    .top(px(placement.y))
                    .w(px(width))
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .font(p::workspace_font())
                    .shadow_md()
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    // Keeps the backdrop from closing the menu out from under
                    // the item the press landed on, before its click fires.
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation()
                    })
                    .on_mouse_down(MouseButton::Right, |_event, _window, cx| {
                        cx.stop_propagation()
                    })
                    .children(rows),
            )
            .popup_motion(if placement.x < f32::from(menu.position.x) {
                PopupSide::Left
            } else {
                PopupSide::Right
            })
    }

    fn conversation_menu_item(
        &self,
        label: &'static str,
        icon_name: &'static str,
        action: ConversationMenuAction,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!(
                "conversation-menu-{}",
                stable_text_hash(label)
            )))
            .h(px(28.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(5.0))
            .text_size(px(11.5))
            .text_color(p::muted())
            .when(!enabled, |item| item.opacity(0.4))
            .when(enabled, |item| {
                item.cursor_pointer()
                    .hover(|style| style.bg(p::hover()).text_color(p::text()))
                    .active(|style| style.bg(p::pressed()))
                    .on_click(
                        cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                shell.apply_conversation_menu_action(action, cx);
                            }
                        }),
                    )
            })
            .document_child(icon(icon_name, 13.0, p::muted()))
            .document_child(label)
            .into_any_element()
    }

    pub(super) fn tab_context_menu(
        &self,
        menu: TabContextMenu,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let actions = menu.actions();
        let width = 208.0;
        // Rows of 28 px, plus the separators and the menu's padding.
        let height = 54.0 + 28.0 * actions.len() as f32;
        let placement = place_pointer_overlay(
            f32::from(viewport.width),
            f32::from(viewport.height),
            f32::from(menu.position.x),
            f32::from(menu.position.y),
            width,
            height,
        );
        let mut items = Vec::with_capacity(actions.len() + 2);
        for (index, action) in actions.iter().copied().enumerate() {
            let label = match action {
                TabMenuAction::Close => self.text(T::CommandPaletteCloseAction),
                TabMenuAction::CloseOthers => self.ui_label("Close Others", "ほかのタブを閉じる"),
                TabMenuAction::CloseToRight => {
                    self.ui_label("Close to Right", "右側のタブを閉じる")
                }
                TabMenuAction::Rename => self.text(T::RenameSession),
                TabMenuAction::TogglePin if menu.pinned => self.text(T::UnpinSession),
                TabMenuAction::TogglePin => self.text(T::PinSession),
                TabMenuAction::SplitRight => self.ui_label("Split Right", "右に分割"),
                TabMenuAction::SplitDown => self.ui_label("Split Down", "下に分割"),
            };
            items.push(self.tab_menu_item(label, action, index, menu.active_index == index, cx));
            if action.ends_group() && index + 1 < actions.len() {
                items.push(self.tab_menu_separator());
            }
        }
        div()
            .id("tab-context-menu-backdrop")
            .absolute()
            .inset_0()
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.tab_context_menu = None;
                cx.notify();
            }))
            .document_child(
                div()
                    .id("tab-context-menu")
                    .absolute()
                    .left(px(placement.x))
                    .top(px(placement.y))
                    .w(px(width))
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .children(items),
            )
            .popup_motion(if placement.x < f32::from(menu.position.x) {
                PopupSide::Left
            } else {
                PopupSide::Right
            })
    }

    pub(super) fn sidebar_project_context_menu(
        &self,
        menu: SidebarProjectMenu,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let width = 248.0;
        let height = 284.0;
        let placement = place_pointer_overlay(
            f32::from(viewport.width),
            f32::from(viewport.height),
            f32::from(menu.position.x),
            f32::from(menu.position.y),
            width,
            height,
        );
        let reveal = sidebar_project_menu_item(
            "sidebar-project-reveal",
            "external-link",
            self.text(T::RevealInFinder),
            menu.active_index == 0,
            cx.surface_listener(|shell, hovered: &bool, _window, cx| {
                if *hovered {
                    if let Some(menu) = shell.sidebar_project_menu.as_mut() {
                        menu.active_index = 0;
                    }
                    cx.notify();
                }
            }),
            cx.surface_listener(|shell, event: &ClickEvent, _window, cx| {
                if event.standard_click() {
                    shell.apply_sidebar_project_menu_action(SidebarProjectMenuAction::Reveal, cx);
                }
            }),
        );
        let remove = sidebar_project_menu_item(
            "sidebar-project-remove",
            "x",
            self.ui_label(
                "Remove project from sidebar",
                "サイドバーからプロジェクトを削除",
            ),
            menu.active_index == 1,
            cx.surface_listener(|shell, hovered: &bool, _window, cx| {
                if *hovered {
                    if let Some(menu) = shell.sidebar_project_menu.as_mut() {
                        menu.active_index = 1;
                    }
                    cx.notify();
                }
            }),
            cx.surface_listener(|shell, event: &ClickEvent, _window, cx| {
                if event.standard_click() {
                    shell.apply_sidebar_project_menu_action(SidebarProjectMenuAction::Remove, cx);
                }
            }),
        );
        let current_color = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| project.id == menu.project_id)
            .and_then(|project| project.badge_color.as_deref());
        let colors = div()
            .h(px(36.0))
            .px(px(7.0))
            .flex()
            .items_center()
            .gap(px(4.0))
            .children(
                crate::settings_policy::PROJECT_PRESETS
                    .iter()
                    .enumerate()
                    .map(|(index, name)| {
                        let project_id = menu.project_id;
                        let name = (*name).to_owned();
                        let selected = current_color == Some(name.as_str());
                        div()
                            .id(("project-color", index))
                            .size(px(18.0))
                            .rounded_full()
                            .bg(project_badge_color(&name).unwrap_or_else(p::muted))
                            .outline(gpui::Outline {
                                color: p::text().into(),
                                width: px(if selected { 2.0 } else { 0.0 }),
                                offset: px(2.0),
                            })
                            .when(!selected, |swatch| {
                                swatch.hover(|style| {
                                    style.outline(gpui::Outline {
                                        color: p::muted().into(),
                                        width: px(1.0),
                                        offset: px(2.0),
                                    })
                                })
                            })
                            .cursor_pointer()
                            .on_click(cx.surface_listener(
                                move |shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        shell.set_project_badge_color(
                                            project_id,
                                            Some(name.clone()),
                                            cx,
                                        );
                                    }
                                },
                            ))
                    }),
            );
        let project_id = menu.project_id;
        let field = crate::color_picker::field(
            "project-color-field",
            self.settings_state.project_picker,
            self.locale(),
            cx.surface_listener(
                move |shell, selection: &crate::color_picker::Selection, _window, cx| {
                    shell.settings_state.project_picker = *selection;
                    let menu = shell.sidebar_project_menu;
                    shell.set_project_badge_color(project_id, Some(selection.hex()), cx);
                    shell.sidebar_project_menu = menu;
                },
            ),
        );
        let picker = div()
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .document_child(colors)
            .document_child(field)
            .document_child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .document_child(
                        div()
                            .id("project-color-clear")
                            .focusable()
                            .tab_stop(true)
                            .text_size(px(11.5))
                            .text_color(p::muted())
                            .when(current_color.is_none(), |button| button.opacity(0.4))
                            .when(current_color.is_some(), |button| {
                                button.cursor_pointer().on_click(cx.surface_listener(
                                    move |shell, _event, _window, cx| {
                                        shell.set_project_badge_color(project_id, None, cx)
                                    },
                                ))
                            })
                            .document_child(self.text(T::ProjectColorClear)),
                    )
                    .document_child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .document_child(
                                current_color
                                    .filter(|value| value.starts_with('#'))
                                    .unwrap_or_default()
                                    .to_owned(),
                            ),
                    ),
            );

        div()
            .id("sidebar-project-menu-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.sidebar_project_menu = None;
                cx.notify();
            }))
            .document_child(
                div()
                    .id("sidebar-project-menu")
                    .absolute()
                    .left(px(placement.x))
                    .top(px(placement.y))
                    .w(px(width))
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .document_child(picker)
                    .document_child(reveal)
                    .document_child(
                        div()
                            .h(px(1.0))
                            .mx(px(4.0))
                            .my(px(4.0))
                            .bg(p::card_border()),
                    )
                    .document_child(remove),
            )
            .popup_motion(if placement.x < f32::from(menu.position.x) {
                PopupSide::Left
            } else {
                PopupSide::Right
            })
    }

    pub(super) fn session_menu_overlay(
        &self,
        menu: SessionMenu,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const WIDTH: f32 = 184.0;
        const SUBMENU_WIDTH: f32 = 220.0;
        const ROW: f32 = 28.0;
        const PADDING: f32 = 4.0;
        const SEPARATOR: f32 = 9.0;
        const CAPTION: f32 = 24.0;
        let viewport = window.viewport_size();
        let items = menu.items();
        let height = PADDING * 2.0 + ROW * items.len() as f32 + SEPARATOR;
        let placement = session_menu::placement(menu.anchor, viewport, gpui::size(WIDTH, height));
        let opens_right = placement.x + WIDTH + SUBMENU_WIDTH + 8.0 <= f32::from(viewport.width);

        let rows = items
            .iter()
            .enumerate()
            .flat_map(|(index, &item)| {
                let (glyph, label): (&'static str, SharedString) = match item {
                    SessionMenuItem::Rename => ("pencil", self.text(T::RenameSession).into()),
                    SessionMenuItem::TogglePin if menu.pinned => {
                        ("pin-off", self.text(T::UnpinSession).into())
                    }
                    SessionMenuItem::TogglePin => ("pin", self.text(T::PinSession).into()),
                    SessionMenuItem::Continue if menu.can_use_worktree => {
                        ("git-branch", self.text(T::ContinueIn).into())
                    }
                    SessionMenuItem::Continue => {
                        ("git-branch", self.text(T::ContinueInNewSession).into())
                    }
                    SessionMenuItem::OpenIn => ("external-link", self.text(T::OpenInLabel).into()),
                    SessionMenuItem::Archive => ("archive", self.text(T::Archive).into()),
                    SessionMenuItem::Delete => ("trash-2", self.text(T::DeleteButton).into()),
                };
                let separator = SessionMenu::separated(item).then(|| {
                    div()
                        .h(px(1.0))
                        .mx(px(4.0))
                        .my(px(4.0))
                        .bg(p::card_border())
                        .into_any_element()
                });
                let row = session_menu_row(
                    SharedString::from(format!("session-menu-{item:?}").to_lowercase()),
                    Some(icon(glyph, 14.0, p::icon_fg()).into_any_element()),
                    label,
                    menu.active_index == index,
                    menu.submenu_of(item).is_some(),
                    cx.surface_listener(move |shell, hovered: &bool, _window, cx| {
                        if *hovered {
                            if let Some(menu) = shell.session_menu.as_mut() {
                                menu.hover(index);
                            }
                            cx.notify();
                        }
                    }),
                    cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            if let Some(command) =
                                shell.session_menu.as_mut().map(|menu| menu.activate(index))
                            {
                                shell.apply_session_menu_command(command, cx);
                            }
                        }
                    }),
                );
                separator.into_iter().chain([row])
            })
            .collect::<Vec<_>>();

        let submenu =
            self.surfaces
                .render("session-submenu", menu.submenu, POPUP_DURATION, |submenu| {
                    let parent = items
                        .iter()
                        .position(|item| menu.submenu_of(*item) == Some(submenu))
                        .unwrap_or_default();
                    let choose = |index: usize| {
                        (
                            cx.surface_listener(move |shell, hovered: &bool, _window, cx| {
                                if *hovered {
                                    if let Some(menu) = shell.session_menu.as_mut() {
                                        menu.hover_submenu(index);
                                    }
                                    cx.notify();
                                }
                            }),
                            cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                                if event.standard_click() {
                                    shell.apply_session_menu_command(
                                        SessionMenuCommand::Choose(submenu, index),
                                        cx,
                                    );
                                }
                            }),
                        )
                    };
                    let selected = |index: usize| menu.submenu_active_index == index;
                    let (caption, rows): (Option<SharedString>, Vec<AnyElement>) = match submenu {
                        SessionSubmenu::Continue => (
                            None,
                            [T::ContinueInNewSession, T::ContinueInNewWorktree]
                                .into_iter()
                                .enumerate()
                                .map(|(index, key)| {
                                    let (hover, click) = choose(index);
                                    session_menu_row(
                                        SharedString::from(format!(
                                            "session-menu-continue-{index}"
                                        )),
                                        None,
                                        self.text(key).into(),
                                        selected(index),
                                        false,
                                        hover,
                                        click,
                                    )
                                })
                                .collect(),
                        ),
                        SessionSubmenu::OpenIn => {
                            let options = crate::open_in::options(self.platform());
                            let copy_index = options.len();
                            let mut rows = options
                                .into_iter()
                                .enumerate()
                                .map(|(index, option)| {
                                    let (hover, click) = choose(index);
                                    session_menu_row(
                                        SharedString::from(format!("session-menu-open-in-{index}")),
                                        Some(open_in_app_icon(option.icon, 16.0)),
                                        option.display_label(self.locale()).into(),
                                        selected(index),
                                        false,
                                        hover,
                                        click,
                                    )
                                })
                                .collect::<Vec<_>>();
                            rows.push(
                                div()
                                    .h(px(1.0))
                                    .mx(px(4.0))
                                    .my(px(4.0))
                                    .bg(p::card_border())
                                    .into_any_element(),
                            );
                            let (hover, click) = choose(copy_index);
                            rows.push(session_menu_row(
                                "session-menu-copy-path".into(),
                                Some(icon("copy", 14.0, p::icon_fg()).into_any_element()),
                                self.text(T::OpenInCopyPath).into(),
                                selected(copy_index),
                                false,
                                hover,
                                click,
                            ));
                            // Name the folder the applications open.
                            let folder = self.session_folder(menu.task_id, cx).and_then(|path| {
                                path.file_name()
                                    .map(|name| name.to_string_lossy().into_owned())
                            });
                            (folder.map(SharedString::from), rows)
                        }
                    };
                    let entries = menu.submenu_len(submenu) as f32;
                    let separators = if submenu == SessionSubmenu::OpenIn {
                        SEPARATOR
                    } else {
                        0.0
                    };
                    let caption_height = if caption.is_some() { CAPTION } else { 0.0 };
                    let submenu_height =
                        PADDING * 2.0 + caption_height + ROW * entries + separators;
                    // The submenu's first entry lines up with its parent row, and
                    // the whole submenu moves up when it would leave the window.
                    let mut top = ROW * parent as f32 - caption_height;
                    let overflow =
                        placement.y + top + submenu_height - (f32::from(viewport.height) - 8.0);
                    if overflow > 0.0 {
                        top -= overflow;
                    }
                    div()
                        .id("session-submenu")
                        .absolute()
                        .left(px(if opens_right {
                            WIDTH - 2.0
                        } else {
                            -SUBMENU_WIDTH + 2.0
                        }))
                        .top(px(top))
                        .w(px(SUBMENU_WIDTH))
                        .p(px(PADDING))
                        .flex()
                        .flex_col()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .children(caption.map(|caption| {
                            div()
                                .h(px(CAPTION))
                                .px(px(8.0))
                                .flex()
                                .items_center()
                                .text_size(px(11.0))
                                .text_color(p::muted())
                                .truncate()
                                .child(caption)
                        }))
                        .children(rows)
                        .popup_motion(if opens_right {
                            PopupSide::Right
                        } else {
                            PopupSide::Left
                        })
                });

        div()
            .id("session-menu-backdrop")
            .absolute()
            .inset_0()
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.session_menu = None;
                cx.notify();
            }))
            .document_child(crate::shell::probe_region(
                "session-menu",
                div()
                    .id("session-menu")
                    .absolute()
                    .left(px(placement.x))
                    .top(px(placement.y))
                    .w(px(WIDTH))
                    .p(px(PADDING))
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .children(rows)
                    .children(submenu),
            ))
            .popup_motion(match menu.anchor {
                SessionMenuAnchor::Button(_) => PopupSide::Bottom,
                SessionMenuAnchor::Pointer(point) if placement.x < f32::from(point.x) => {
                    PopupSide::Left
                }
                SessionMenuAnchor::Pointer(_) => PopupSide::Right,
            })
    }

    pub(super) fn tab_menu_item(
        &self,
        label: &'static str,
        action: TabMenuAction,
        index: usize,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!("tab-menu-{action:?}")))
            .h(px(28.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .rounded(px(5.0))
            .text_size(px(12.0))
            .cursor_pointer()
            .when(selected, |item| item.bg(p::hover()))
            .hover(|style| style.bg(p::hover()))
            .active(|style| style.bg(p::pressed()))
            .on_hover(
                cx.surface_listener(move |shell, hovered: &bool, _window, cx| {
                    if *hovered {
                        if let Some(menu) = shell.tab_context_menu.as_mut() {
                            if menu.active_index != index {
                                menu.active_index = index;
                                cx.notify();
                            }
                        }
                    }
                }),
            )
            .on_click(
                cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                    if event.standard_click() {
                        cx.stop_propagation();
                        shell.apply_tab_menu_action(action, cx);
                    }
                }),
            )
            .document_child(label)
            .into_any_element()
    }

    pub(super) fn tab_menu_separator(&self) -> AnyElement {
        div()
            .h(px(1.0))
            .mx(px(4.0))
            .my(px(3.0))
            .bg(p::card_border())
            .into_any_element()
    }

    pub(super) fn toggle_title_bar_more(&mut self, cx: &mut Context<Self>) {
        self.title_bar_more_open = !self.title_bar_more_open;
        self.cli_status_menu_open = false;
        self.feedback_popover_open = false;
        self.release_notes_open = false;
        cx.notify();
    }

    /// Distance from the window's right edge to the overflow button's right
    /// edge; its menu and the feedback popover hang from there.
    pub(super) fn title_bar_more_right(&self, window: &Window) -> f32 {
        // From the right: reserve, trailing drag handle, [edge], right dock.
        let edge = if self.edge_enabled() {
            titlebar::BUTTON + titlebar::GAP
        } else {
            0.0
        };
        super::window_frame::right_reserve(window)
            + titlebar::DRAG_HANDLE
            + titlebar::GAP
            + edge
            + titlebar::BUTTON
            + titlebar::GAP
    }

    pub(super) fn title_bar_more_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let right = self.title_bar_more_right(window);
        let row = |id: &'static str,
                   glyph: &'static str,
                   label: SharedString,
                   detail: Option<SharedString>| {
            div()
                .id(id)
                .h(px(30.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(p::text())
                .hover(|style| style.bg(p::hover()))
                .document_child(icon(glyph, 14.0, p::muted()))
                .document_child(div().flex_1().min_w_0().truncate().document_child(label))
                .when_some(detail, |row, detail| {
                    row.document_child(
                        div()
                            .flex_none()
                            .font(titlebar::version_font())
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .document_child(detail),
                    )
                })
        };
        div()
            .id("title-bar-more-backdrop")
            .absolute()
            .inset_0()
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.title_bar_more_open = false;
                cx.notify();
            }))
            .document_child(
                self.laid_out_for(
                    vec!["overlay.title-bar-more".into()],
                    div()
                        .id("title-bar-more-menu")
                        .absolute()
                        .right(px(right))
                        .top(px(TOP_BAR_HEIGHT + 2.0))
                        .w(px(220.0))
                        .p(px(4.0))
                        .flex()
                        .flex_col()
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .shadow_md()
                        .on_click(|_event, _window, cx| cx.stop_propagation())
                        .document_child(
                            row(
                                "title-bar-more-release-notes",
                                "file-text",
                                self.text(T::ReleaseNotesTitle).into(),
                                Some(format!("v{}", crate::product::version()).into()),
                            )
                            .on_click(cx.surface_listener(
                                |shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        shell.title_bar_more_open = false;
                                        shell.release_notes_open = true;
                                        cx.notify();
                                    }
                                },
                            )),
                        )
                        .document_child(
                            row(
                                "title-bar-more-feedback",
                                "message-square",
                                self.text(T::Feedback).into(),
                                None,
                            )
                            .on_click(cx.surface_listener(
                                |shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        shell.title_bar_more_open = false;
                                        shell.toggle_feedback_popover(cx);
                                    }
                                },
                            )),
                        ),
                ),
            )
            .into_any_element()
    }

    /// The folder the session works in, when this machine has it.
    pub(super) fn session_folder(&self, task_id: TaskId, cx: &App) -> Option<PathBuf> {
        let task = self.sessions.read(cx).display_task(task_id)?;
        let project_folder = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| project.id == task.project_id)
            .map_or("", |project| project.git_repo_path.as_str());
        let runs = self
            .sessions
            .read(cx)
            .task_runs()
            .get(&task_id)
            .map_or(&[][..], |state| state.runs());
        crate::session_run_state::session_folder(runs, None, project_folder)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    }

    /// Opens the session's folder in `application`, which conflicts then open
    /// in too.
    pub(super) fn open_session_in(
        &mut self,
        task_id: TaskId,
        application: crate::open_in::OpenInAppId,
        cx: &mut Context<Self>,
    ) {
        self.open_in_app = application;
        let value = serde_json::Value::String(application.storage_value().into());
        self.draft_ui_state
            .insert(crate::open_in::STORAGE_KEY.into(), value.clone());
        self.api
            .set_ui_value(crate::open_in::STORAGE_KEY.into(), Some(value));
        let Some(option) = crate::open_in::selected_option(application, self.platform()) else {
            return;
        };
        let Some(path) = self.session_folder(task_id, cx) else {
            self.show_toast(self.text(T::WorkspaceNotSetError).into(), true, cx);
            return;
        };
        let label = option.display_label(self.locale());
        self.open_in_application(
            path.to_string_lossy().into_owned(),
            option.id,
            move |shell, error, cx| {
                shell.show_toast(
                    crate::open_in::error_description(
                        label,
                        &error,
                        shell.locale(),
                        shell.platform(),
                    ),
                    true,
                    cx,
                )
            },
            cx,
        );
    }

    pub(super) fn copy_session_folder(&mut self, task_id: TaskId, cx: &mut Context<Self>) {
        let Some(path) = self.session_folder(task_id, cx) else {
            self.show_toast(self.text(T::WorkspaceNotSetError).into(), true, cx);
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
        self.show_toast(self.text(T::OpenInPathCopied).into(), false, cx);
    }

    pub(super) fn toggle_feedback_popover(&mut self, cx: &mut Context<Self>) {
        self.feedback_popover_open = !self.feedback_popover_open;
        self.feedback_category = None;
        self.feedback_sending = false;
        self.feedback_error = None;
        self.feedback_include_diagnostics = false;
        self.cli_status_menu_open = false;
        self.release_notes_open = false;
        self.feedback_input
            .update(cx, |input, cx| input.set_content("", cx));
        cx.notify();
    }

    pub(super) fn choose_feedback_category(
        &mut self,
        category: FeedbackCategory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.feedback_category = Some(category);
        self.feedback_error = None;
        self.feedback_include_diagnostics = false;
        self.feedback_input
            .update(cx, |input, cx| input.set_content("", cx));
        self.feedback_input
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        cx.notify();
    }

    pub(super) fn submit_feedback(&mut self, cx: &mut Context<Self>) {
        let message = self.feedback_input.read(cx).content().to_string();
        self.submit_feedback_message(message, cx);
    }

    pub(super) fn submit_feedback_message(&mut self, message: String, cx: &mut Context<Self>) {
        let Some(category) = self.feedback_category else {
            return;
        };
        let message = message.trim().to_string();
        if message.is_empty() || self.feedback_sending {
            return;
        }
        self.feedback_sending = true;
        self.feedback_error = None;
        let diagnostics =
            self.feedback_include_diagnostics
                .then_some(crate::feedback::FeedbackDiagnostics {
                    backend_state: if self.backend_ready {
                        "ready"
                    } else {
                        "unavailable"
                    },
                });
        let sent = self.host.submit_feedback(crate::feedback::submission(
            category,
            &message,
            diagnostics.as_ref(),
            self.clock.environment().platform,
        ));
        cx.spawn(async move |shell, cx| {
            let result = crate::feedback::outcome(sent.await);
            let _ = shell.update(cx, |shell, cx| {
                shell.feedback_sending = false;
                match result {
                    Ok(()) => {
                        shell.feedback_popover_open = false;
                        shell.feedback_category = None;
                        shell.feedback_include_diagnostics = false;
                        shell
                            .feedback_input
                            .update(cx, |input, cx| input.set_content("", cx));
                        let message = shell.text(T::FeedbackSuccess).into();
                        shell.show_toast(message, false, cx);
                    }
                    Err(error) => {
                        tracing::warn!(target: "feedback", %error, "feedback submission failed");
                        shell.show_toast(shell.text(T::FeedbackError).into(), true, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn updater_action_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (label, icon_name, accent, enabled, action) = match &self.updater.view {
            crate::updater::UpdateView::Available(_) => (
                self.text(T::UpdateButtonAvailable).to_string(),
                "circle-arrow-up",
                true,
                true,
                0,
            ),
            crate::updater::UpdateView::Downloading { percent, .. } => (
                self.text_with(
                    T::UpdateButtonDownloading,
                    &[("percent", &percent.round().to_string())],
                ),
                "loader",
                true,
                false,
                0,
            ),
            crate::updater::UpdateView::Downloaded { .. } => (
                self.text(T::UpdateRestartButton).to_string(),
                "rotate-ccw",
                true,
                true,
                1,
            ),
            crate::updater::UpdateView::Installing { .. } => (
                self.text(T::UpdateRestartButton).to_string(),
                "loader",
                true,
                false,
                0,
            ),
            crate::updater::UpdateView::Error { .. } => (
                self.text(T::UpdateRetryButton).to_string(),
                "circle-alert",
                false,
                true,
                2,
            ),
            crate::updater::UpdateView::Hidden
            | crate::updater::UpdateView::Checking
            | crate::updater::UpdateView::Disabled => return None,
        };
        Some(
            div()
                .id("app-update-action")
                .tooltip_text(
                    cx,
                    crate::updater::action_tooltip(&self.updater.view, self.locale()),
                    ui_core::MOTION.tooltip_delay,
                )
                .ml(px(titlebar::CONTROL_MARGIN))
                .flex_none()
                .h(px(titlebar::BUTTON))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(titlebar::GAP))
                .rounded(px(6.0))
                .bg(if accent {
                    titlebar::primary()
                } else {
                    titlebar::foreground_alpha(0.0)
                })
                .text_color(if accent {
                    titlebar::primary_foreground()
                } else {
                    titlebar::muted()
                })
                .font(p::workspace_font())
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .when(!enabled, |button| button.opacity(0.6))
                .when(enabled, |button| {
                    button
                        .cursor_pointer()
                        .hover(move |style| {
                            if accent {
                                style.opacity(0.9)
                            } else {
                                style
                                    .bg(titlebar::hover())
                                    .text_color(titlebar::foreground())
                            }
                        })
                        .on_click(cx.surface_listener(
                            move |shell, event: &ClickEvent, _window, cx| {
                                if !event.standard_click() {
                                    return;
                                }
                                cx.stop_propagation();
                                match action {
                                    0 => shell.start_update_download(cx),
                                    1 => shell.start_update_install(cx),
                                    2 => shell.start_update_check(true, cx),
                                    _ => {}
                                }
                            },
                        ))
                })
                .document_child(if enabled {
                    icon(
                        icon_name,
                        titlebar::ICON,
                        if accent {
                            titlebar::primary_foreground()
                        } else {
                            titlebar::muted()
                        },
                    )
                    .into_any_element()
                } else {
                    crate::icons::spinner(
                        titlebar::ICON,
                        if accent {
                            titlebar::primary_foreground()
                        } else {
                            titlebar::muted()
                        },
                    )
                })
                .document_child(div().max_w(px(140.0)).truncate().child(label))
                .into_any_element(),
        )
    }

    pub(super) fn top_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        use titlebar::Slot;
        let left_hidden = titlebar::left_hidden(
            self.workspace.chrome.left_dock.collapsed,
            self.pane_maximized,
        );
        let cli_anchor = self.cli_status_anchor.clone();
        let shell_id = cx.entity_id();
        let mut updater_action = self.updater_action_button(cx);
        let has_update = updater_action.is_some();
        let slots = titlebar::slots(left_hidden, self.edge_enabled());
        let caption_buttons = super::window_frame::draws_caption_buttons(window);
        let bar_left = std::rc::Rc::new(std::cell::Cell::new(0.0_f32));
        div()
            .id("main-titlebar")
            .relative()
            .h(px(TOP_BAR_HEIGHT))
            .flex_none()
            .child(
                canvas(
                    {
                        let bar_left = bar_left.clone();
                        move |bounds, _, _| bar_left.set(f32::from(bounds.left()))
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .flex()
            .items_center()
            .gap(px(titlebar::GAP))
            .pl(px(if self.platform() == ui_core::host::Platform::Mac {
                titlebar::MAC_INSET
            } else {
                titlebar::OTHER_INSET
            }))
            // Windows caption buttons sit flush with the window's edge.
            .pr(px(
                if caption_buttons && self.platform() == ui_core::host::Platform::Windows {
                    0.0
                } else {
                    titlebar::RIGHT_INSET
                },
            ))
            .bg(titlebar::surface())
            .children(
                slots
                    .into_iter()
                    .filter(|slot| *slot != Slot::Update || has_update)
                    .map(|slot| match slot {
                        Slot::Left => {
                            div()
                                .flex_none()
                                .relative()
                                .ml(px(titlebar::CONTROL_MARGIN))
                                .document_child(self.laid_out_for(
                                    vec!["toolbar.left-dock".into()],
                                    icon_button(
                                        "toggle-left-dock",
                                        "panel-left",
                                        titlebar::ICON,
                                        !left_hidden,
                                        cx.surface_listener(|shell, _event, _window, cx| {
                                            shell.toggle_left_dock(cx)
                                        }),
                                        self.text(crate::workspace_shell::dock_tooltip(
                                            true,
                                            left_hidden,
                                        )),
                                        cx,
                                    ),
                                ))
                                .when_some(
                                    crate::workspace_shell::running_badge(
                                        self.pane_maximized
                                            || self.workspace.chrome.left_dock.collapsed,
                                        self.sessions
                                            .read(cx)
                                            .backend_tasks()
                                            .iter()
                                            .filter(|task| {
                                                self.session_activity(task, cx).is_busy()
                                                    && self.workspace.active_project().and_then(
                                                        |project| project.server_project_id,
                                                    ) == Some(task.project_id)
                                            })
                                            .count(),
                                    ),
                                    |toggle, badge| {
                                        toggle.document_child(
                                            div()
                                                .absolute()
                                                .right(px(titlebar::BADGE_OFFSET))
                                                .top(px(titlebar::BADGE_OFFSET))
                                                .min_w(px(titlebar::BADGE_HEIGHT))
                                                .h(px(titlebar::BADGE_HEIGHT))
                                                .px(px(titlebar::BADGE_PADDING))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .shadow(vec![gpui::BoxShadow {
                                                    color: titlebar::background().into(),
                                                    offset: gpui::point(px(0.0), px(0.0)),
                                                    blur_radius: px(0.0),
                                                    spread_radius: px(titlebar::BADGE_RING),
                                                    inset: false,
                                                }])
                                                .rounded_full()
                                                .bg(titlebar::primary())
                                                .text_color(titlebar::primary_foreground())
                                                .text_size(px(9.0))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .line_height(px(9.0))
                                                .child(badge),
                                        )
                                    },
                                )
                                .into_any_element()
                        }
                        Slot::Search => div()
                            .flex_none()
                            .document_child(self.laid_out_for(
                                vec!["toolbar.command-palette".into()],
                                icon_button(
                                    "titlebar-search",
                                    "search",
                                    titlebar::ICON,
                                    false,
                                    cx.surface_listener(|shell, _event, window, cx| {
                                        shell.open_command_palette(window, cx)
                                    }),
                                    format!(
                                        "{}  {}",
                                        self.text(T::OpenCommandPalette),
                                        secondary_shortcut("K")
                                    ),
                                    cx,
                                ),
                            ))
                            .into_any_element(),
                        Slot::Inbox => self.inbox_button(true, cx),
                        Slot::History => div()
                            .ml(px(titlebar::CONTROL_MARGIN))
                            .flex_none()
                            .flex()
                            .items_center()
                            .document_child(self.laid_out_for(
                                vec!["toolbar.navigate-back".into()],
                                history_button(
                                    "navigate-back",
                                    "arrow-left",
                                    self.can_navigate_back(cx),
                                    cx.surface_listener(
                                        |shell, event: &ClickEvent, _window, cx| {
                                            if event.standard_click() {
                                                shell.navigate_back(cx);
                                            }
                                        },
                                    ),
                                    self.text(T::NavigateBack),
                                    cx,
                                ),
                            ))
                            .document_child(self.laid_out_for(
                                vec!["toolbar.navigate-forward".into()],
                                history_button(
                                    "navigate-forward",
                                    "arrow-right",
                                    self.can_navigate_forward(cx),
                                    cx.surface_listener(
                                        |shell, event: &ClickEvent, _window, cx| {
                                            if event.standard_click() {
                                                shell.navigate_forward(cx);
                                            }
                                        },
                                    ),
                                    self.text(T::NavigateForward),
                                    cx,
                                ),
                            ))
                            .into_any_element(),
                        Slot::Spacer | Slot::DragHandle => div()
                            .id(if slot == Slot::Spacer {
                                "header-drag-region"
                            } else {
                                "header-trailing-drag-region"
                            })
                            .h_full()
                            .when(slot == Slot::Spacer, |d| {
                                // The free span is where the sole pane's tab
                                // strip floats; record it in bar coordinates.
                                let lane = self.title_bar_lane.clone();
                                let bar_left = bar_left.clone();
                                d.flex_1().min_w_0().child(
                                    canvas(
                                        move |bounds, _, cx| {
                                            let origin = bar_left.get();
                                            let next = Some((
                                                f32::from(bounds.left()) - origin,
                                                f32::from(bounds.right()) - origin,
                                            ));
                                            if lane.replace(next) != next {
                                                cx.notify(shell_id);
                                            }
                                        },
                                        |_, _, _, _| {},
                                    )
                                    .size_full(),
                                )
                            })
                            .when(slot == Slot::DragHandle, |d| {
                                d.flex_none().w(px(titlebar::DRAG_HANDLE))
                            })
                            .map(super::window_frame::drag_region)
                            .into_any_element(),
                        Slot::Update => updater_action.take().expect("filtered update action"),
                        Slot::Agent => div()
                            .id("cli-status-trigger")
                            .group("cli-status-trigger")
                            .flex_none()
                            .relative()
                            .ml(px(4.0))
                            .size(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .hover(|style| {
                                style
                                    .bg(titlebar::hover())
                                    .text_color(titlebar::foreground())
                            })
                            .on_click(cx.surface_listener(
                                |shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        shell.toggle_cli_status_menu(cx);
                                    }
                                },
                            ))
                            .tooltip_text(
                                cx,
                                self.ui_label("Agent status", "エージェントの状態"),
                                120,
                            )
                            .document_child(
                                canvas(
                                    {
                                        let cli_anchor = cli_anchor.clone();
                                        move |bounds, _, cx| {
                                            if cli_anchor.replace(bounds) != bounds {
                                                cx.notify(shell_id);
                                            }
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0(),
                            )
                            .text_color(titlebar::muted())
                            .document_child(
                                icon("terminal", titlebar::ICON, titlebar::muted())
                                    .group_hover("cli-status-trigger", |style| {
                                        style.text_color(titlebar::foreground())
                                    }),
                            )
                            .when(self.agent_status_badge(cx), |button| {
                                button.document_child(
                                    div()
                                        .absolute()
                                        .right(px(titlebar::BADGE_OFFSET))
                                        .top(px(titlebar::BADGE_OFFSET))
                                        .size(px(6.0))
                                        .rounded_full()
                                        .bg(gpui::rgb(0xf59e0b)),
                                )
                            })
                            .into_any_element(),
                        Slot::More => self.laid_out_for(
                            vec!["toolbar.more".into()],
                            icon_button(
                                "title-bar-more",
                                "ellipsis",
                                titlebar::ICON,
                                self.title_bar_more_open,
                                cx.surface_listener(|shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        shell.toggle_title_bar_more(cx);
                                    }
                                }),
                                self.text(T::MoreActions),
                                cx,
                            ),
                        ),
                        Slot::Settings => self.laid_out_for(
                            vec!["toolbar.settings".into()],
                            icon_button(
                                "open-settings",
                                "settings",
                                titlebar::ICON,
                                false,
                                cx.surface_listener(|shell, _, _, cx| shell.open_settings(cx)),
                                ui_core::i18n::Locale::En.original_text(T::SettingsTitle),
                                cx,
                            ),
                        ),
                        Slot::Right => self.laid_out_for(
                            vec!["toolbar.right-dock".into()],
                            icon_button(
                                "toggle-right-dock",
                                "panel-right",
                                titlebar::ICON,
                                !self.pane_maximized
                                    && !self.workspace.chrome.right_dock.collapsed
                                    && self.workspace.chrome.right_dock.active_panel.is_some(),
                                cx.surface_listener(|shell, _, _, cx| shell.toggle_right_dock(cx)),
                                if self.pane_maximized
                                    || self.workspace.chrome.right_dock.collapsed
                                    || self.workspace.chrome.right_dock.active_panel.is_none()
                                {
                                    self.ui_label("Open right panel", "右パネルを開く")
                                } else {
                                    self.ui_label("Close right panel", "右パネルを閉じる")
                                },
                                cx,
                            ),
                        ),
                        Slot::Edge => icon_button(
                            "switch-to-edge",
                            titlebar::to_edge_glyph(self.edge_side(cx)),
                            titlebar::ICON,
                            false,
                            cx.surface_listener(|shell, _, _, cx| {
                                shell.lifecycle(ui_core::host::Lifecycle::HideToEdge, cx)
                            }),
                            self.text(T::SwitchToEdge),
                            cx,
                        ),
                    }),
            )
            .when(caption_buttons, |bar| {
                bar.child(super::window_frame::caption_buttons(window))
            })
            .into_any_element()
    }

    pub(super) fn cli_status_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let cli_status = self.agents.read(cx).cli_status();
        let loading = cli_status.is_loading();
        let status = cli_status.status().cloned();
        let refresh_shell = cx.weak_entity();
        let body = if let Some(status) = &status {
            let mut rows = vec![self.cli_status_chro_row(status, cx)];
            rows.push(agent_controls::agent_status_separator());
            rows.push(self.agent_skill_row(cx));
            rows.push(agent_controls::agent_status_separator());
            rows.extend(
                status
                    .agents
                    .iter()
                    .enumerate()
                    .map(|(index, status)| self.cli_status_agent_row(index, status, cx)),
            );
            rows
        } else if loading {
            vec![div()
                .px(px(8.0))
                .py(px(12.0))
                .flex()
                .items_center()
                .gap(px(7.0))
                .text_size(px(12.0))
                .text_color(p::muted())
                .document_child(self.ui_label("Probing CLIs…", "CLI を確認中…"))
                .into_any_element()]
        } else {
            vec![div()
                .px(px(8.0))
                .py(px(12.0))
                .text_size(px(12.0))
                .text_color(p::muted())
                .document_child(self.ui_label("No data.", "データがありません"))
                .into_any_element()]
        };

        div()
            .id("cli-status-backdrop")
            .absolute()
            .inset_0()
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.cli_status_menu_open = false;
                cx.notify();
            }))
            .document_child(
                self.laid_out_for(
                    vec!["overlay.cli-status".into()],
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .position(self.cli_status_anchor.get().bottom_right())
                        .offset(gpui::point(px(0.0), px(4.0)))
                        .snap_to_window()
                        .document_child(ViewportHeightLimit {
                            fraction: 1.0,
                            maximum: f32::MAX,
                            inset: f32::from(self.cli_status_anchor.get().bottom()) + 8.0,
                            element: div()
                                .id("cli-status-menu")
                                .w(px(320.0))
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .rounded(px(9.0))
                                .border_1()
                                .border_color(p::card_border())
                                .bg(p::card_bg())
                                .shadow_md()
                                .on_click(|_event, _window, cx| cx.stop_propagation())
                                .document_child(
                                    div()
                                        .py(px(6.0))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .px(px(8.0))
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .document_child(
                                            self.ui_label("Agent status", "エージェントの状態"),
                                        )
                                        .document_child(
                                            self.laid_out_for(
                                                vec!["cli-status.refresh".into()],
                                                div()
                                                    .id("refresh-cli-status")
                                                    .size(px(20.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(px(4.0))
                                                    .cursor_pointer()
                                                    .hover(|style| style.bg(p::hover()))
                                                    .tooltip_text(
                                                        cx,
                                                        Locale::En.original_text(
                                                            T::AgentsCliStatusRefresh,
                                                        ),
                                                        120,
                                                    )
                                                    .on_click(move |_event, _window, cx| {
                                                        cx.stop_propagation();
                                                        let _ = refresh_shell.update(
                                                            cx,
                                                            |shell, cx| {
                                                                shell.refresh_cli_status(cx)
                                                            },
                                                        );
                                                    })
                                                    .document_child(if loading {
                                                        crate::icons::spinner(12.0, p::muted())
                                                    } else {
                                                        icon("rotate-ccw", 12.0, p::muted())
                                                            .into_any_element()
                                                    }),
                                            ),
                                        ),
                                )
                                .document_child(agent_controls::agent_status_separator())
                                .document_child(
                                    div()
                                        .id("cli-status-scroll")
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .py(px(4.0))
                                        .children(body),
                                ),
                        }),
                ),
            )
            .popup_motion(PopupSide::Bottom)
    }

    pub(super) fn release_notes_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let release_rows =
            crate::changelog::releases()
                .iter()
                .enumerate()
                .map(|(release_index, release)| {
                    let current = crate::changelog::is_current_version(&release.version);
                    let note_rows = release.notes.iter().enumerate().map(|(note_index, note)| {
                        div()
                            .id(SharedString::from(format!(
                                "release-note-{release_index}-{note_index}"
                            )))
                            .flex()
                            .gap(px(9.0))
                            .text_size(px(13.0))
                            .line_height(px(19.0))
                            .text_color(p::text())
                            .document_child(
                                div()
                                    .mt(px(8.0))
                                    .size(px(4.0))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(p::muted()),
                            )
                            .document_child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .document_child(changelog_note_styled_text(note)),
                            )
                    });
                    div()
                        .id(SharedString::from(format!("release-entry-{release_index}")))
                        .flex()
                        .flex_col()
                        .when(release_index > 0, |entry| entry.mt(px(20.0)))
                        .document_child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .document_child(
                                    div()
                                        .text_size(px(14.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .document_child(format!(
                                            "v{}",
                                            release.version.trim_start_matches('v')
                                        )),
                                )
                                .when(current, |heading| {
                                    heading.document_child(
                                        div()
                                            .rounded_full()
                                            .bg(p::primary_alpha(0.10))
                                            .px(px(8.0))
                                            .py(px(2.0))
                                            .text_size(px(10.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(p::blue())
                                            .document_child(self.text(T::ReleaseNotesCurrentBadge)),
                                    )
                                }),
                        )
                        .when(!release.notes.is_empty(), |entry| {
                            entry.document_child(
                                div()
                                    .mt(px(10.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(7.0))
                                    .children(note_rows),
                            )
                        })
                });

        div()
            .id("release-notes-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .backdrop_motion(p::backdrop())
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.release_notes_open = false;
                cx.notify();
            }))
            .document_child(
                self.laid_out_for(
                    vec!["overlay.release-notes".into()],
                    div()
                        .id("release-notes-modal")
                        .w(px(560.0))
                        .max_h(relative(0.8))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .shadow_md()
                        .on_click(|_event, _window, cx| cx.stop_propagation())
                        .document_child(
                            div()
                                .h(px(56.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(20.0))
                                .border_b_1()
                                .border_color(p::card_border())
                                .document_child(
                                    div()
                                        .text_size(px(14.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .document_child(self.text(T::ReleaseNotesTitle)),
                                )
                                .document_child(
                                    div()
                                        .rounded_full()
                                        .bg(p::hover())
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .text_size(px(11.0))
                                        .text_color(p::muted())
                                        .document_child(format!("v{}", crate::product::version())),
                                )
                                .document_child(div().flex_1())
                                .when(
                                    !matches!(
                                        self.updater.view,
                                        crate::updater::UpdateView::Disabled
                                    ),
                                    |header| {
                                        header.document_child(
                                            div()
                                                .id("release-check-updates")
                                                .h(px(24.0))
                                                .px(px(7.0))
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .rounded(px(5.0))
                                                .text_size(px(11.0))
                                                .text_color(p::muted())
                                                .when(!self.updater.busy(), |button| {
                                                    button
                                                        .cursor_pointer()
                                                        .hover(|style| {
                                                            style
                                                                .bg(p::hover())
                                                                .text_color(p::text())
                                                        })
                                                        .on_click(cx.surface_listener(
                                                            |shell, _event, _window, cx| {
                                                                shell.start_update_check(true, cx);
                                                            },
                                                        ))
                                                })
                                                .when(self.updater.busy(), |button| {
                                                    button.opacity(0.5)
                                                })
                                                .child(if self.updater.busy() {
                                                    crate::icons::spinner(12.0, p::muted())
                                                } else {
                                                    icon("rotate-ccw", 12.0, p::muted())
                                                        .into_any_element()
                                                })
                                                .document_child(self.text(T::ReleaseCheckAction)),
                                        )
                                    },
                                )
                                .document_child(
                                    div()
                                        .id("release-notes-close")
                                        .size(px(24.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(5.0))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.surface_listener(
                                            |shell, _event, _window, cx| {
                                                shell.release_notes_open = false;
                                                cx.notify();
                                            },
                                        ))
                                        .document_child(icon("x", 14.0, p::muted())),
                                ),
                        )
                        .document_child(
                            div()
                                .id("release-notes-scroll")
                                .min_h_0()
                                .overflow_y_scroll()
                                .px(px(20.0))
                                .py(px(16.0))
                                .children(release_rows),
                        )
                        .dialog_content_motion(),
                ),
            )
            .into_any_element()
    }

    pub(super) fn settings_modal(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut settings_tab = Tab::new(TabKind::Settings);
        settings_tab.id = TabId(uuid::Uuid::from_u128(0x73657474696e6773));
        let content = self.pane_content(Some(&settings_tab), cx);
        let settings_focus = self.settings_state.settings_focus.clone();

        div()
            .id("settings-modal-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            // The desktop baseline is 90vh tall and
            // `calc(100vw - 2rem)` wide. Vertical padding here would make
            // 90% relative to an already shortened box.
            .px(px(16.0))
            .backdrop_motion(p::backdrop())
            .on_click(
                cx.surface_listener(|shell, event: &ClickEvent, window, cx| {
                    if event.standard_click() {
                        shell.close_settings(window, cx);
                    }
                }),
            )
            .document_child(
                self.laid_out_for(
                    vec!["overlay.settings".into()],
                    crate::shell::probe_region(
                        "settings-modal",
                        div()
                            .id("settings-modal")
                            .relative()
                            .track_focus(&settings_focus)
                            .on_key_down(cx.surface_listener(
                                |shell, event: &KeyDownEvent, window, cx| {
                                    if event.keystroke.key.eq_ignore_ascii_case("escape") {
                                        shell.handle_settings_escape(window, cx);
                                        window.prevent_default();
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .w_full()
                            .max_w(px(1280.0))
                            .h(relative(0.9))
                            .flex()
                            .overflow_hidden()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::card_bg())
                            .shadow_lg()
                            .on_click(|_event, _window, cx| cx.stop_propagation())
                            .document_child(content)
                            .document_child(
                                self.laid_out_for(
                                    vec!["settings.modal.close".into()],
                                    div()
                                        .id("settings-modal-close")
                                        .absolute()
                                        .right(px(14.0))
                                        .top(px(14.0))
                                        .size(px(28.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(5.0))
                                        .text_color(p::muted())
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()).text_color(p::text()))
                                        .active(|style| style.bg(p::pressed()))
                                        .on_click(cx.surface_listener(
                                            |shell, event: &ClickEvent, window, cx| {
                                                if event.standard_click() {
                                                    cx.stop_propagation();
                                                    shell.close_settings(window, cx);
                                                }
                                            },
                                        ))
                                        .document_child(icon("x", 16.0, p::text())),
                                ),
                            )
                            .dialog_content_motion(),
                    ),
                ),
            )
            .into_any_element()
    }

    pub(super) fn feedback_popover(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let feedback_right = self.title_bar_more_right(window);
        let category_rows =
            FeedbackCategory::ALL
                .into_iter()
                .enumerate()
                .map(|(index, category)| {
                    div()
                        .id(SharedString::from(format!("feedback-category-{index}")))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .px(px(8.0))
                        .py(px(7.0))
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(cx.surface_listener(
                            move |shell, event: &ClickEvent, window, cx| {
                                if event.standard_click() {
                                    cx.stop_propagation();
                                    shell.choose_feedback_category(category, window, cx);
                                }
                            },
                        ))
                        .document_child(icon(category.icon(), 15.0, p::muted()))
                        .document_child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .document_child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .document_child(self.text(category.title_key())),
                                )
                                .document_child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.0))
                                        .text_color(p::muted())
                                        .document_child(self.text(category.description_key())),
                                ),
                        )
                });
        let can_send = self.feedback_category.is_some()
            && !self.feedback_input.read(cx).content().trim().is_empty()
            && !self.feedback_sending;
        let feedback_preview = self.feedback_category.map(|category| {
            let diagnostics =
                self.feedback_include_diagnostics
                    .then_some(crate::feedback::FeedbackDiagnostics {
                        backend_state: if self.backend_ready {
                            "ready"
                        } else {
                            "unavailable"
                        },
                    });
            crate::feedback::submission(
                category,
                self.feedback_input.read(cx).content().trim(),
                diagnostics.as_ref(),
                self.clock.environment().platform,
            )
        });

        div()
            .id("feedback-backdrop")
            .absolute()
            .inset_0()
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.feedback_popover_open = false;
                shell.feedback_category = None;
                shell.feedback_error = None;
                cx.notify();
            }))
            .document_child(self.laid_out_for(vec!["overlay.feedback".into()], 
                div()
                    .id("feedback-popover")
                    .absolute()
                    .right(px(feedback_right))
                    .top(px(TOP_BAR_HEIGHT + 2.0))
                    .w(px(320.0))
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .shadow_md()
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .document_child(
                        div()
                            .h(px(34.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(8.0))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .when(self.feedback_category.is_some(), |header| {
                                header.document_child(
                                    div()
                                        .id("feedback-back")
                                        .size(px(22.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.surface_listener(
                                            |shell, event: &ClickEvent, _window, cx| {
                                                if event.standard_click() {
                                                    cx.stop_propagation();
                                                    shell.feedback_category = None;
                                                    shell.feedback_error = None;
                                                    cx.notify();
                                                }
                                            },
                                        ))
                                        .document_child(icon("arrow-left", 13.0, p::muted())),
                                )
                            })
                            .document_child(
                                self.feedback_category
                                    .map(|category| self.text(category.title_key()))
                                    .unwrap_or_else(|| self.text(T::Feedback)),
                            )
                            .document_child(div().flex_1())
                            .document_child(
                                div()
                                    .id("feedback-close")
                                    .size(px(22.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(p::hover()))
                                    .on_click(cx.surface_listener(
                                        |shell, event: &ClickEvent, _window, cx| {
                                            if event.standard_click() {
                                                shell.feedback_popover_open = false;
                                                shell.feedback_category = None;
                                                shell.feedback_error = None;
                                                cx.notify();
                                            }
                                        },
                                    ))
                                    .document_child(icon("x", 13.0, p::muted())),
                            ),
                    )
                    .document_child(div().h(px(1.0)).mx(px(4.0)).bg(p::card_border()))
                    .when(self.feedback_category.is_none(), |popover| {
                        popover
                            .document_child(div().py(px(3.0)).children(category_rows))
                            .document_child(div().h(px(1.0)).mx(px(4.0)).bg(p::card_border()))
                            .document_child(
                                div()
                                    .id("feedback-follow-x")
                                    .h(px(30.0))
                                    .px(px(8.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .rounded(px(5.0))
                                    .text_size(px(12.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(p::hover()))
                                    .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                                        shell.open_external_url("https://x.com/n_asuy", cx)
                                    }))
                                    .document_child(div().w(px(15.0)).text_center().document_child("𝕏"))
                                    .document_child(self.text(T::FeedbackFollowX))
                                    .document_child(div().flex_1())
                                    .document_child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(p::muted())
                                            .document_child("@n_asuy"),
                                    ),
                            )
                    })
                    .when_some(self.feedback_category, |popover, _category| {
                        popover.document_child(
                            div()
                                .p(px(8.0))
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .document_child(
                                    input_chrome(&self.feedback_input, cx)
                                        .h(px(112.0))
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .bg(p::canvas())
                                        .overflow_hidden()
                                        .document_child(self.feedback_input.clone()),
                                )
                                .document_child(
                                    div()
                                        .id("feedback-diagnostics-consent")
                                        .flex()
                                        .items_start()
                                        .gap(px(8.0))
                                        .p(px(7.0))
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.surface_listener(
                                            |shell, event: &ClickEvent, _window, cx| {
                                                if event.standard_click()
                                                    && !shell.feedback_sending
                                                {
                                                    shell.feedback_include_diagnostics = !shell
                                                        .feedback_include_diagnostics;
                                                    cx.notify();
                                                }
                                            },
                                        ))
                                        .document_child(
                                            div()
                                                .mt(px(1.0))
                                                .size(px(15.0))
                                                .flex_none()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded(px(4.0))
                                                .border_1()
                                                .border_color(if self.feedback_include_diagnostics {
                                                    p::blue()
                                                } else {
                                                    p::card_border()
                                                })
                                                .when(self.feedback_include_diagnostics, |box_| {
                                                    box_.bg(p::blue()).document_child(icon(
                                                        "check",
                                                        10.0,
                                                        p::primary_foreground(),
                                                    ))
                                                }),
                                        )
                                        .document_child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .document_child(
                                                    div()
                                                        .text_size(px(11.0))
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .document_child(self.text(
                                                            T::FeedbackIncludeDiagnostics,
                                                        )),
                                                )
                                                .document_child(
                                                    div()
                                                        .mt(px(2.0))
                                                        .text_size(px(9.5))
                                                        .line_height(px(14.0))
                                                        .text_color(p::muted())
                                                        .document_child(self.text(
                                                            T::FeedbackIncludeDiagnosticsDescription,
                                                        )),
                                                ),
                                        ),
                                )
                                .when_some(feedback_preview, |form, preview| {
                                    let category = preview
                                        .get("category")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned();
                                    let version = preview
                                        .get("appVersion")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned();
                                    let platform = preview
                                        .get("platform")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned();
                                    let diagnostics = preview
                                        .get("diagnostics")
                                        .map_or(self.ui_label("not attached", "添付なし"), |_| self.ui_label("backend state only", "バックエンドの状態のみ"));
                                    form.document_child(
                                        div()
                                            .id("feedback-payload-preview")
                                            .p(px(7.0))
                                            .rounded(px(6.0))
                                            .bg(p::hover())
                                            .font_family(p::MONO_FONT)
                                            .text_size(px(9.5))
                                            .line_height(px(14.0))
                                            .text_color(p::muted())
                                            .document_child(self.ui_label("Payload preview", "送信内容の確認"))
                                            .document_child(if self.locale() == Locale::Ja {
                                                format!("分類 {category} · アプリ {version} · 環境 {platform} · 診断情報 {diagnostics}")
                                            } else {
                                                format!("category: {category} · app: {version} · platform: {platform} · diagnostics: {diagnostics}")
                                            })
                                            .document_child(self.ui_label("message: exactly the text shown above", "メッセージは上の内容のまま送信します")),
                                    )
                                })
                                .when_some(self.feedback_error.clone(), |form, error| {
                                    form.document_child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(p::error_text())
                                            .document_child(error),
                                    )
                                })
                                .document_child(
                                    div().flex().justify_end().document_child(
                                        div()
                                            .id("feedback-send")
                                            .h(px(28.0))
                                            .px(px(10.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .rounded(px(6.0))
                                            .bg(p::blue())
                                            .text_color(p::primary_foreground())
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .when(can_send, |button| {
                                                button
                                                    .cursor_pointer()
                                                    .hover(|style| style.opacity(0.9))
                                                    .on_click(cx.surface_listener(
                                                        |shell, _event, _window, cx| {
                                                            shell.submit_feedback(cx)
                                                        },
                                                    ))
                                            })
                                            .when(!can_send, |button| button.opacity(0.5))
                                            .document_child(if self.feedback_sending { crate::icons::spinner(13.0, p::card_bg()) } else { icon("arrow-up", 13.0, p::card_bg()).into_any_element() })
                                            .document_child(if self.feedback_sending {
                                                self.text(T::FeedbackSending)
                                            } else {
                                                self.text(T::FeedbackSend)
                                            }),
                                    ),
                                ),
                        )
                    }),
            ))
            .popup_motion(PopupSide::Bottom)
    }

    pub(super) fn onboarding_agent_choices(&self, cx: &App) -> Vec<crate::onboarding::AgentChoice> {
        let install_status = self.agents.read(cx).install_status();
        let status = install_status.status();
        let checking = matches!(
            install_status,
            ExecutorInstallStatusState::NotLoaded | ExecutorInstallStatusState::Loading(None)
        );
        backend_protocol::BaseCodingAgent::ALL
            .into_iter()
            .map(|executor| (executor, self.executor_option_label(executor)))
            .map(|(executor, label)| {
                let info = status.map(|status| status.agent(executor));
                let detection = if checking {
                    crate::onboarding::AgentDetection::Checking
                } else {
                    info.map_or(crate::onboarding::AgentDetection::Missing, |info| {
                        if info.installed {
                            crate::onboarding::AgentDetection::Installed(
                                info.detected_version.clone(),
                            )
                        } else {
                            crate::onboarding::AgentDetection::Missing
                        }
                    })
                };
                crate::onboarding::AgentChoice {
                    executor,
                    label,
                    detection,
                }
            })
            .collect()
    }

    pub(super) fn onboarding_git_detection(&self, cx: &App) -> crate::onboarding::AgentDetection {
        match self.agents.read(cx).install_status() {
            ExecutorInstallStatusState::NotLoaded | ExecutorInstallStatusState::Loading(None) => {
                crate::onboarding::AgentDetection::Checking
            }
            state => state
                .status()
                .map_or(crate::onboarding::AgentDetection::Missing, |status| {
                    if status.git.installed {
                        crate::onboarding::AgentDetection::Installed(
                            status.git.detected_version.clone(),
                        )
                    } else {
                        crate::onboarding::AgentDetection::Missing
                    }
                }),
        }
    }

    pub(super) fn onboarding_overlay(
        &self,
        state: crate::onboarding::OnboardingState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::onboarding::{CapabilityAction, OnboardingStep};
        let on_capabilities = state.step == OnboardingStep::Capabilities;
        let capability_actions = self.onboarding_capability_actions();
        let cli_error = self.agents.read(cx).install_status().error().map(|error| {
            if self.locale() == Locale::Ja {
                format!("CLI を検出できませんでした（{error}）")
            } else {
                format!("CLI detection failed: {error}")
            }
        });
        let project_error = self
            .settings_state
            .onboarding
            .error
            .clone()
            .or_else(|| self.project_open_error.clone());
        let _layout = super::LaidOutScope::enter(&self.painted_accessibility);
        crate::onboarding::onboarding_overlay(
            crate::onboarding::OnboardingView {
                locale: self.locale(),
                state,
                can_skip_welcome: crate::project_history::can_skip_onboarding(&self.draft_ui_state),
                theme: self.settings_state.app_settings.appearance.theme,
                agents: self.onboarding_agent_choices(cx),
                git_detection: self.onboarding_git_detection(cx),
                cli_error,
                project_error,
                capability_controls: on_capabilities.then(|| {
                    crate::onboarding::CapabilityControls {
                        skill: self.agent_skill_control(
                            Some(&self.agent_skill),
                            false,
                            !capability_actions.contains(&CapabilityAction::InstallSkill),
                            cx,
                        ),
                        command: self.cli_registration_control(
                            Some(&self.cli_registration),
                            false,
                            !capability_actions.contains(&CapabilityAction::RegisterCommand),
                            cx,
                        ),
                    }
                }),
                setup_on_continue: on_capabilities && !capability_actions.is_empty(),
                capability_busy: self.onboarding_capability_busy(),
            },
            crate::onboarding::OnboardingCallbacks {
                on_close: Box::new(
                    cx.surface_listener(|shell, _event, _window, cx| shell.complete_onboarding(cx)),
                ),
                on_get_started: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                    shell.enter_onboarding_agent_step(cx)
                })),
                on_back: Box::new(
                    cx.surface_listener(|shell, _event, _window, cx| shell.onboarding_back(cx)),
                ),
                on_skip: Box::new(
                    cx.surface_listener(|shell, _event, _window, cx| shell.complete_onboarding(cx)),
                ),
                on_continue: Box::new(
                    cx.surface_listener(|shell, _event, _window, cx| shell.onboarding_continue(cx)),
                ),
                on_select_agent: {
                    let select = cx.surface_listener(
                        |shell, executor: &backend_protocol::BaseCodingAgent, _window, cx| {
                            shell.select_onboarding_agent(*executor, cx);
                        },
                    );
                    Box::new(move |executor, window, cx| select(&executor, window, cx))
                },
                on_agent_guide: {
                    let guide = cx.surface_listener(
                        |shell, executor: &backend_protocol::BaseCodingAgent, _window, cx| {
                            shell.open_external_url(
                                crate::onboarding::install_guide_url(*executor),
                                cx,
                            );
                        },
                    );
                    Box::new(move |executor, window, cx| guide(&executor, window, cx))
                },
                on_retry_agents: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                    shell.api.request_executor_install_status();
                    cx.notify();
                })),
                on_toggle_skill: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                    shell.toggle_onboarding_capability(CapabilityAction::InstallSkill, cx)
                })),
                on_toggle_command: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                    shell.toggle_onboarding_capability(CapabilityAction::RegisterCommand, cx)
                })),
                on_system_theme: Box::new(cx.surface_listener(|shell, _event, window, cx| {
                    shell.set_theme(ui_core::ThemeMode::System, window, cx)
                })),
                on_light_theme: Box::new(cx.surface_listener(|shell, _event, window, cx| {
                    shell.set_theme(ui_core::ThemeMode::Light, window, cx)
                })),
                on_dark_theme: Box::new(cx.surface_listener(|shell, _event, window, cx| {
                    shell.set_theme(ui_core::ThemeMode::Dark, window, cx)
                })),
                on_open_workspace: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                    shell.choose_onboarding_workspace_folder(cx)
                })),
            },
        )
    }

    pub(super) fn onboarding_developer_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        crate::onboarding::developer_panel(
            self.locale(),
            crate::onboarding::OnboardingState::is_complete(&self.draft_ui_state),
            Box::new(
                cx.surface_listener(|shell, _event, _window, cx| {
                    shell.reopen_onboarding(false, cx)
                }),
            ),
            Box::new(
                cx.surface_listener(|shell, _event, _window, cx| shell.reopen_onboarding(true, cx)),
            ),
        )
    }

    pub(super) fn cli_status_chro_row(
        &self,
        status: &backend_protocol::CliStatusResponse,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .px(px(8.0))
            .py(px(6.0))
            .document_child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .document_child(icon(
                        if status.update_available {
                            "triangle-alert"
                        } else {
                            "circle-check"
                        },
                        14.0,
                        if status.update_available {
                            p::amber()
                        } else {
                            p::emerald()
                        },
                    ))
                    .document_child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .document_child("chro"),
                    )
                    .document_child(
                        self.laid_out_for(
                            vec!["cli-status.chro-releases".into()],
                            div()
                                .id("cli-status-chro-releases")
                                .size(px(16.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(3.0))
                                .cursor_pointer()
                                .hover(|style| style.text_color(p::text()))
                                .tooltip_text(
                                    cx,
                                    self.ui_label("chro releases", "chro のリリース一覧"),
                                    ui_core::MOTION.tooltip_delay,
                                )
                                .on_click(cx.surface_listener(|shell, _, _, cx| {
                                    shell.open_external_url(&server_contract::releases_url(), cx)
                                }))
                                .document_child(icon("external-link", 12.0, p::muted())),
                        ),
                    )
                    .document_child(div().flex_1())
                    .document_child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .document_child(if self.locale() == Locale::Ja {
                                format!("サーバー {}", status.server_version)
                            } else {
                                format!("server {}", status.server_version)
                            }),
                    ),
            )
            .document_child(
                div()
                    .mt(px(4.0))
                    .ml(px(20.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .document_child(cli_status_meta_line(
                        Locale::En.original_text(T::UpdateUnknownVersion),
                        status
                            .latest_release
                            .clone()
                            .unwrap_or_else(|| "unknown".into()),
                    ))
                    .document_child(self.cli_registration_control(
                        Some(&self.cli_registration),
                        true,
                        true,
                        cx,
                    )),
            )
            .into_any_element()
    }

    pub(super) fn cli_status_agent_row(
        &self,
        index: usize,
        status: &backend_protocol::CliStatus,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let (label, homepage) = match backend_protocol::BaseCodingAgent::from_cli_name(&status.name)
        {
            Some(executor) => (
                self.executor_option_label(executor),
                Some(crate::onboarding::install_guide_url(executor)),
            ),
            None => (status.name.as_str(), None),
        };
        let homepage = homepage.map(str::to_string);
        let version = status.version.clone().unwrap_or_else(|| {
            if status.found {
                self.ui_label("version n/a", "バージョン不明").into()
            } else {
                self.ui_label("not found", "見つかりません").into()
            }
        });
        let mut details = Vec::new();
        if status.found {
            if let Some(path) = status.path.clone() {
                details.push(cli_status_meta_line("path", path));
            }
            if let Some(source) = status.source.clone() {
                details.push(cli_status_meta_line("source", source));
            }
        } else {
            details.push(
                div()
                    .text_size(px(11.0))
                    .line_height(px(14.0))
                    .text_color(p::muted())
                    .document_child(status.install_hint.clone())
                    .into_any_element(),
            );
        }

        self.laid_out_for(
            vec![format!("overlay.cli-status.agent.{}", status.name)],
            div()
                .px(px(8.0))
                .py(px(6.0))
                .document_child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .document_child(icon(
                            if status.found {
                                "circle-check"
                            } else {
                                "circle-x"
                            },
                            14.0,
                            if status.found {
                                p::emerald()
                            } else {
                                p::muted()
                            },
                        ))
                        .document_child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .document_child(label.to_string()),
                        )
                        .when_some(homepage, |row, homepage| {
                            row.document_child(
                                self.laid_out_for(
                                    vec![format!("cli-status.agent-guide:{}", status.name)],
                                    div()
                                        .id(SharedString::from(format!(
                                            "cli-status-install-guide-{index}"
                                        )))
                                        .size(px(16.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(3.0))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(_cx.surface_listener(
                                            move |shell, _event, _window, cx| {
                                                cx.stop_propagation();
                                                shell.open_external_url(&homepage, cx);
                                            },
                                        ))
                                        .tooltip_text(
                                            _cx,
                                            format!("{label} install guide"),
                                            ui_core::MOTION.tooltip_delay,
                                        )
                                        .document_child(icon("external-link", 12.0, p::muted())),
                                ),
                            )
                        })
                        .document_child(div().flex_1())
                        .document_child(
                            div()
                                .text_size(px(11.0))
                                .text_color(p::muted())
                                .document_child(version),
                        ),
                )
                .when(!details.is_empty(), |row| {
                    row.document_child(
                        div()
                            .mt(px(4.0))
                            .ml(px(20.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .children(details),
                    )
                })
                .into_any_element(),
        )
    }

    pub(super) fn left_dock(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.sidebar_rows_cached(cx);
        let ancestry = self.sidebar_row_ancestry.borrow().clone();
        self.sync_sidebar_rows(&rows, cx);
        self.sync_sidebar_reveals(&rows, cx);
        self.sync_relation_refs(cx);
        let relations = self.sidebar_relations(cx);
        let shell = cx.entity().downgrade();
        let document = DocumentScope::current().unwrap_or_else(|| self.document_selection.clone());

        div()
            .relative()
            .w(px(self.workspace.chrome.left_dock.width))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .min_w_0()
            .document_child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(SIDEBAR_ROW_GAP))
                    .px(px(SIDEBAR_INSET_X))
                    .pt(px(8.0))
                    .pb(px(4.0))
                    .document_child(self.new_chat_row(cx))
                    .document_child(self.inbox_button(false, cx))
                    .document_child(self.automations_nav_row(cx)),
            )
            .document_child(
                div()
                    .id("navigation-list")
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .on_hover(cx.surface_listener(|shell, hovered: &bool, _window, cx| {
                        shell.sidebar_relation_list_hover(*hovered, cx);
                    }))
                    .document_child(
                        self.accessible_scope(
                            super::sidebar::SIDEBAR_ACCESSIBILITY_SCOPE,
                            list(
                                self.sidebar_list_state.clone(),
                                move |index, _window, cx| {
                                    shell
                                        .upgrade()
                                        .map(|shell| {
                                            shell.update(cx, |shell, cx| {
                                                let _scope = DocumentScope::enter(document.clone());
                                                shell.render_sidebar_virtual_row(
                                                    index, &rows, &relations, &ancestry, cx,
                                                )
                                            })
                                        })
                                        .unwrap_or_else(|| div().into_any_element())
                                },
                            )
                            .size_full()
                            .pb(px(12.0)),
                            cx,
                        ),
                    ),
            )
            .children(self.resident_drain_notice(cx))
            .document_child(self.dock_resize_handle(DockSide::Left, cx))
            .into_any_element()
    }

    pub(super) fn new_chat_row(&self, cx: &mut Context<Self>) -> AnyElement {
        const ID: &str = "new-chat";
        sidebar_nav_row(
            ID,
            false,
            false,
            icon("navigation-down", 16.0, p::icon_fg())
                .group_hover(ID, |style| style.text_color(p::text())),
            self.text(T::NewChat),
            Some(
                keyboard_hint(&["mod", "N"])
                    .id("sidebar-new-chat-hint")
                    .opacity(0.0)
                    .group_hover(ID, |style| style.opacity(1.0))
                    .into_any_element(),
            ),
        )
        .on_click(cx.surface_listener(|shell, _event, _window, cx| shell.open_general_chat(cx)))
        .into_any_element()
    }

    pub(super) fn sidebar_session_group_header(
        &self,
        group: &SidebarSessionGroup,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let collapse_key = group.key.clone();
        let element_id = SharedString::from(format!("sidebar-session-group-{}", group.key));
        sidebar_row(
            0,
            crate::icons::disclosure_chevron(
                !collapsed,
                14.0,
                p::chevron(),
                crate::motion::Motion::new(150, crate::motion::ui_standard_ease),
            ),
        )
        .id(element_id)
        .h(px(SIDEBAR_ROW_HEIGHT))
        .cursor_pointer()
        .hover(|style| style.bg(p::hover()))
        .on_click(
            cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                if event.standard_click() {
                    if !shell.collapsed_session_groups.remove(&collapse_key) {
                        shell.collapsed_session_groups.insert(collapse_key.clone());
                    }
                    cx.notify();
                }
            }),
        )
        .document_child(
            div()
                .flex_1()
                .min_w_0()
                .ellipsize()
                .text_size(px(13.0))
                .line_height(px(20.0))
                .text_color(p::tree_text())
                .document_child(group.name.clone()),
        )
        .into_any_element()
    }

    /// A top-level band heading (Pinned / Projects / Chats / Sessions) that
    /// doubles as the band's collapse control.
    ///
    /// A muted caption, so the band reads as a label over its rows. The
    /// chevron shows on hover and while the band is collapsed. The band that
    /// holds the session list carries the list's own controls: customize
    /// (grouping, order, display, filters) and adding a project.
    pub(super) fn sidebar_section_header(
        &self,
        section: crate::session_preferences::SidebarSection,
        collapsed: bool,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::session_preferences::SidebarSection;
        let id = section.storage_value();
        let group_name = SharedString::from(format!("sidebar-section-{id}"));
        let focus = self.header_focus_handle(format!("sidebar-section-{id}"), cx);
        let list_controls = matches!(section, SidebarSection::Projects | SidebarSection::Sessions);
        let filtering = crate::sidebar_view::read_filters(&self.draft_ui_state).is_active();
        div()
            .id(SharedString::from(format!("sidebar-section-header-{id}")))
            .track_focus(&focus)
            .group(group_name.clone())
            .flex_none()
            .mt(px(12.0))
            .h(px(28.0))
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.0))
            .pl(px(SIDEBAR_CAPTION_X))
            .pr(px(2.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
            .on_click(
                cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                    if crate::workspace_shell::header_activates(event) {
                        shell.toggle_sidebar_section_collapsed(section, cx);
                    }
                }),
            )
            .document_child(
                div()
                    .flex_none()
                    .ellipsize()
                    .text_size(px(13.0))
                    .line_height(px(16.0))
                    .text_color(p::caption_text())
                    .document_child(self.sidebar_section_label_text(section)),
            )
            .document_child(
                div()
                    .flex_none()
                    .size(px(12.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!collapsed, |chevron| {
                        chevron
                            .opacity(0.0)
                            .group_hover(group_name.clone(), |style| style.opacity(1.0))
                    })
                    .document_child(crate::icons::disclosure_chevron(
                        !collapsed,
                        12.0,
                        p::quiet_text(),
                        crate::motion::Motion::new(150, crate::motion::ui_standard_ease),
                    )),
            )
            .when(collapsed && count > 0, |header| {
                // The count answers "what am I hiding?" while collapsed.
                header.document_child(
                    div()
                        .id("sidebar-section-count")
                        .flex_none()
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(p::quiet_text())
                        .document_child(count.to_string()),
                )
            })
            .document_child(div().flex_1())
            .when(section == SidebarSection::Chats, |header| {
                header.document_child(sidebar_header_action(
                    "sidebar-chats-archive",
                    "archive",
                    self.chats_archive_open(),
                    cx.surface_listener(|shell, event: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        shell.open_chats_archive_popover(event.position().y, window, cx);
                    }),
                    self.text(T::Archive),
                    cx,
                ))
            })
            .when(list_controls, |header| {
                header
                    .document_child(sidebar_header_action(
                        "sidebar-customize",
                        "list-filter",
                        filtering,
                        cx.surface_listener(|shell, event: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            shell.toggle_sidebar_customize(event.position(), window, cx);
                        }),
                        self.text(T::SidebarCustomize),
                        cx,
                    ))
                    .document_child(sidebar_header_action(
                        "sidebar-add-project",
                        "folder-plus",
                        false,
                        cx.surface_listener(|shell, event: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            shell.toggle_project_switcher(event.position(), window, cx);
                        }),
                        self.text(T::OpenAnotherProject),
                        cx,
                    ))
            })
            .into_any_element()
    }

    pub(super) fn sidebar_project_header(
        &self,
        group: &SidebarProjectGroup,
        collapsed: bool,
        row_index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let files_shown = self
            .directories
            .projects
            .get(&group.id)
            .is_some_and(|state| state.tree.shows_files);
        let files_focus = self
            .directories
            .file_toggle_focus
            .borrow_mut()
            .entry(group.id)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let project_id = group.id;
        let menu_project_id = group.id;
        let chevron_project_id = group.id;
        let new_chat_project_id = group.id;
        let archive_project_id = group.id;
        let group_name = SharedString::from(format!("sidebar-project-row-{}", group.id));
        let focus = self.header_focus_handle(format!("sidebar-project-{project_id}"), cx);
        let project_path = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| project.git_repo_path.clone())
            .unwrap_or_else(|| group.name.clone());
        // The folder is the collapse control: open while the project's rows
        // show, tinted with its badge color.
        let folder = div()
            .id(SharedString::from(format!(
                "sidebar-project-chevron-{}",
                group.id
            )))
            .size(px(16.0))
            .flex()
            .items_center()
            .justify_center()
            .on_click(
                cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                    if crate::workspace_shell::header_activates(event) {
                        cx.stop_propagation();
                        shell.toggle_project_collapsed(chevron_project_id, cx);
                    }
                }),
            )
            .document_child(icon(
                if collapsed { "folder" } else { "folder-open" },
                16.0,
                group
                    .badge_color
                    .as_deref()
                    .and_then(project_badge_color)
                    .unwrap_or_else(p::icon_fg),
            ));
        sidebar_row(0, folder)
            .id(SharedString::from(format!("sidebar-project-{}", group.id)))
            .track_focus(&focus)
            .tooltip_text(cx, project_path, ui_core::MOTION.tooltip_delay)
            .group(group_name.clone())
            .h(px(SIDEBAR_ROW_HEIGHT))
            .cursor_pointer()
            .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
            .hover(|style| style.bg(p::hover()))
            .on_click(
                cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                    if !crate::workspace_shell::header_activates(event) {
                        return;
                    }
                    if shell.collapsed_projects.remove(&project_id) {
                        cx.notify();
                    }
                    shell.open_project(project_id, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.surface_listener(move |shell, event: &MouseDownEvent, window, cx| {
                    shell.open_sidebar_project_menu(menu_project_id, event.position, window, cx);
                }),
            )
            .document_child(
                div()
                    .flex_1()
                    .min_w_0()
                    .ellipsize()
                    .text_size(px(13.0))
                    .line_height(px(20.0))
                    .text_color(p::tree_text())
                    .document_child(group.name.clone()),
            )
            // Actions appear on hover; the file toggle also stays visible while
            // on, so a section showing files never reads as a project without
            // sessions. New session keeps the right edge.
            .document_child(
                div()
                    .id("sidebar-project-actions")
                    .flex()
                    .flex_none()
                    .items_center()
                    // The archive lives on the server, not in the sidebar's
                    // feed, so the action is always offered; an empty archive
                    // says so in the popover.
                    .document_child(
                        div()
                            .opacity(0.0)
                            .group_hover(group_name.clone(), |style| style.opacity(1.0))
                            .document_child(sidebar_row_action(
                                ("sidebar-project-archive", row_index),
                                "archive",
                                20.0,
                                cx.surface_listener(
                                    move |shell, event: &ClickEvent, window, cx| {
                                        if crate::workspace_shell::header_activates(event) {
                                            cx.stop_propagation();
                                            shell.open_archive_popover(
                                                archive_list::ArchiveScope::Project(
                                                    archive_project_id,
                                                ),
                                                event.position().y,
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                ),
                            )),
                    )
                    .document_child(
                        self.accessible(
                            format!("sidebar-project-files-{project_id}"),
                            super::sidebar::routed_node(
                                accesskit::Role::Button,
                                self.text(T::ShowProjectFiles),
                                format!("directory.toggle:{project_id}"),
                            )
                            .state(crate::accessibility::NodeState {
                                toggled: Some(files_shown),
                                ..Default::default()
                            }),
                            div()
                                .id(SharedString::from(format!(
                                    "sidebar-project-files-{project_id}"
                                )))
                                .track_focus(&files_focus)
                                .tab_index(0)
                                .size(px(20.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(|style| style.bg(p::row_action_hover()))
                                .when(files_shown, |button| button.bg(p::hover()))
                                .when(!files_shown, |button| {
                                    button
                                        .opacity(0.0)
                                        .group_hover(group_name.clone(), |style| style.opacity(1.0))
                                        .focus_visible(|style| style.opacity(1.0))
                                })
                                .tooltip_text(
                                    cx,
                                    self.text(T::ShowProjectFiles),
                                    ui_core::MOTION.tooltip_dense_delay,
                                )
                                .on_click(cx.surface_listener(
                                    move |shell, event: &ClickEvent, _window, cx| {
                                        if crate::workspace_shell::header_activates(event) {
                                            cx.stop_propagation();
                                            shell.toggle_project_files(project_id, cx);
                                        }
                                    },
                                ))
                                .document_child(icon(
                                    "folder-tree",
                                    14.0,
                                    if files_shown { p::text() } else { p::icon_fg() },
                                )),
                        ),
                    )
                    .document_child(
                        div()
                            .opacity(0.0)
                            .group_hover(group_name, |style| style.opacity(1.0))
                            .document_child(sidebar_row_action(
                                ("sidebar-project-new-chat", row_index),
                                "plus",
                                20.0,
                                cx.surface_listener(
                                    move |shell, event: &ClickEvent, _window, cx| {
                                        if crate::workspace_shell::header_activates(event) {
                                            cx.stop_propagation();
                                            shell.new_session_for_project(new_chat_project_id, cx);
                                        }
                                    },
                                ),
                            )),
                    ),
            )
            .into_any_element()
    }

    /// The session-list status marker, so a session reads the same wherever it
    /// is listed.
    pub(super) fn session_status_marker(
        &self,
        task: &backend_protocol::Task,
        cx: &Context<Self>,
    ) -> AnyElement {
        match self.session_marker(task, cx) {
            TaskStatusMarker::Cleaned => div()
                .id(SharedString::from(format!("cleaned-marker-{}", task.id)))
                .relative()
                .tooltip_text(
                    cx,
                    self.text(T::SessionWorktreeCleaned),
                    ui_core::MOTION.tooltip_delay,
                )
                .child(icon("circle-slash", 10.0, p::quiet_text()))
                .into_any_element(),
            TaskStatusMarker::FailedUnread => {
                icon("triangle-alert", 12.0, p::failed_marker()).into_any_element()
            }
            TaskStatusMarker::CompletedUnread => {
                icon("circle-filled", 10.0, p::unread_marker()).into_any_element()
            }
            // A quiet dot: most rows carry it, so it must not compete with
            // the marks that mean something.
            TaskStatusMarker::Default => div()
                .size(px(6.0))
                .rounded_full()
                .bg(p::quiet_text())
                .into_any_element(),
        }
    }

    /// Where the session's merge stands, in the place of its relative time:
    /// a green pull request mark while its pull request is open, a purple
    /// merge mark once its work merged. A merged row also offers to archive
    /// it, since archiving is what is left to do.
    pub(super) fn session_merge_mark(
        &self,
        task: &backend_protocol::types::Task,
        row_index: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (glyph, color, label, merged) = match task.merge_state? {
            backend_protocol::SessionMergeState::Open => {
                ("git-pull-request", p::pr_open(), T::SessionPrOpen, false)
            }
            backend_protocol::SessionMergeState::Merged => (
                "git-pull-request-merged",
                p::pr_merged(),
                T::SessionMerged,
                true,
            ),
            backend_protocol::SessionMergeState::Unknown => return None,
        };
        let archive_task_id = task.id;
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .document_child(
                    div()
                        .id(("sidebar-session-merge-state", row_index))
                        .flex()
                        .items_center()
                        .tooltip_text(cx, self.text(label), ui_core::MOTION.tooltip_delay)
                        .document_child(icon(glyph, 14.0, color)),
                )
                .when(merged, |mark| {
                    mark.document_child(
                        div()
                            .id(("sidebar-session-merged-archive", row_index))
                            .flex_none()
                            .size(px(22.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::card_bg())
                            .cursor_pointer()
                            .hover(|style| style.bg(p::row_action_hover()))
                            .tooltip_text(cx, self.text(T::Archive), ui_core::MOTION.tooltip_delay)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.surface_listener(
                                move |shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        shell.archive_session(archive_task_id, cx);
                                    }
                                },
                            ))
                            .document_child(icon("archive", 14.0, p::icon_fg())),
                    )
                })
                .into_any_element(),
        )
    }

    /// The end of an idle session row, by the Show options: the pull
    /// request's mark, an automation's next run, or the last-activity time.
    pub(super) fn session_row_detail(
        &self,
        task: &backend_protocol::Task,
        row_index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let show = crate::sidebar_view::read_show(&self.draft_ui_state);
        if let Some(mark) = show
            .pull_request
            .then(|| self.session_merge_mark(task, row_index, cx))
            .flatten()
        {
            mark
        } else if let Some((next, timezone)) = self
            .session_automation(task.id)
            .filter(|automation| automation.enabled)
            .and_then(|automation| {
                automation
                    .next_run_at
                    .map(|next| (next, automation.timezone.clone()))
            })
        {
            // An automation session's next run, in the place of its
            // relative time.
            let context = self.automation_context(&timezone);
            let tooltip = self.text_with(
                T::AutomationNextRunTitle,
                &[(
                    "time",
                    &crate::automations::format::full_run_time(next, &context),
                )],
            );
            div()
                .id(("sidebar-session-next-run", row_index))
                .whitespace_nowrap()
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(p::quiet_text())
                .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
                .document_child(crate::automations::format::compact_run_time(
                    next,
                    self.utc_now(),
                    &context,
                ))
                .into_any_element()
        } else if show.updated_time {
            div()
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(p::quiet_text())
                .document_child(ui_core::i18n::format_relative_time(
                    self.locale(),
                    self.utc_now().timestamp_millis(),
                    task.updated_at.timestamp_millis(),
                    ui_core::i18n::RelativeTimeStyle::Compact,
                ))
                .into_any_element()
        } else {
            div().into_any_element()
        }
    }

    pub(super) fn sidebar_session_row(
        &self,
        task: &backend_protocol::Task,
        placement: sidebar::SidebarSessionRowPlacement,
        project_label: Option<String>,
        row_index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sidebar::SidebarSessionRowPlacement {
            pinned,
            nesting,
            running_delegations,
        } = placement;
        let show = crate::sidebar_view::read_show(&self.draft_ui_state);
        let unread = self.sidebar_task_unread(task, cx);
        let task_id = task.id;
        let hover_task_id = task.id;
        let pin_task_id = task.id;
        let archive_task_id = task.id;
        let menu_task_id = task.id;
        let title = task.title.clone();
        let keyboard_task_id = task.id;
        let keyboard_title = task.title.clone();
        let focus_handle = self
            .conversation_views
            .sidebar_session_focus_handles
            .borrow_mut()
            .entry(task.id)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let group_name = SharedString::from(format!("sidebar-session-row-{}", task.id));
        let activity = self.session_activity(task, cx);
        // A running row spins (or pauses on a question); an idle one carries
        // its last-activity stamp. Either way the hovered row trades that
        // status for its actions, so the two never share the trailing slot.
        let right_indicator = if activity.is_busy() {
            self.session_activity_indicator(activity.needs_input())
        } else if nesting.hidden_needs_input {
            div()
                .id(("sidebar-session-hidden-input", row_index))
                .tooltip_text(
                    cx,
                    self.text(T::DelegationAwaitingInput),
                    ui_core::MOTION.tooltip_delay,
                )
                .document_child(self.session_activity_indicator(true))
                .into_any_element()
        } else {
            self.session_row_detail(task, row_index, cx)
        };
        let active = self.session_ui.active_task == Some(task.id)
            || self
                .pending_task_route(task.id, cx)
                .is_some_and(|(tab_id, _)| {
                    self.active_surface_tab().map(|tab| tab.id) == Some(tab_id)
                });
        let marker = self.session_leading_marker(task, cx);
        let subline = crate::session_rows::session_subline(
            task,
            activity,
            project_label.as_deref(),
            nesting.depth > 0,
            show.summary,
        )
        .map(|subline| match subline {
            crate::session_rows::SessionSubline::Note(text)
            | crate::session_rows::SessionSubline::Summary(text)
            | crate::session_rows::SessionSubline::Project(text) => {
                sidebar_row_subline(text.to_string())
            }
            crate::session_rows::SessionSubline::Forked(title) => sidebar_row_relation(
                "git-fork",
                p::continuation(),
                p::continuation(),
                self.text_with(T::ForkedFrom, &[("title", title)]),
            ),
            crate::session_rows::SessionSubline::Delegated(title) => sidebar_row_relation(
                "send",
                p::blue(),
                p::quiet_text(),
                self.text_with(T::DelegatedFrom, &[("title", title)]),
            ),
        });
        let host_name = show
            .environment
            .then(|| self.session_host_name(task.id))
            .flatten();
        let branch = show.branch.then(|| task.branch.clone()).flatten();
        let payload = SessionDragPayload {
            task_id: task.id.to_string(),
            branch: task.branch.clone(),
            title: task.title.clone(),
        };
        let drag = SessionDrag {
            data_type: SESSION_DRAG_DATA_TYPE,
            wire_payload: serialize_session_drag_payload(&payload),
            title: if task.title.trim().is_empty() {
                task.id.to_string().chars().take(8).collect()
            } else {
                task.title.clone()
            },
            position: Point::default(),
        };
        let trailing = if self.sidebar_hovered_session == Some(task.id) {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .document_child(sidebar_row_action(
                    ("sidebar-session-pin", row_index),
                    if pinned { "pin-filled" } else { "pin" },
                    18.0,
                    cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.toggle_session_pin(pin_task_id, cx);
                        }
                    }),
                ))
                .document_child(sidebar_row_action(
                    ("sidebar-session-archive", row_index),
                    "archive",
                    18.0,
                    cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.archive_session(archive_task_id, cx);
                        }
                    }),
                ))
                .document_child(sidebar_row_action(
                    ("sidebar-session-delete", row_index),
                    "trash-2",
                    18.0,
                    cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.request_session_delete(archive_task_id, cx);
                        }
                    }),
                ))
                .into_any_element()
        } else {
            right_indicator
        };

        let target = div()
            .id(SharedString::from(format!("sidebar-session-{}", task.id)))
            .group(group_name.clone())
            .cursor_pointer()
            .on_hover(
                cx.surface_listener(move |shell, hovered: &bool, _window, cx| {
                    shell.sidebar_row_hover(hover_task_id, *hovered, cx);
                }),
            )
            .on_drag(drag, |drag: &SessionDrag, position, _window, cx| {
                let mut preview = drag.clone();
                preview.position = position;
                cx.new(|_| preview)
            })
            .on_click(
                cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                    if event.standard_click() {
                        shell.dismiss_sidebar_preview();
                        shell.open_session(task_id, title.clone(), cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.surface_listener(move |shell, event: &MouseDownEvent, window, cx| {
                    shell.open_session_menu(
                        menu_task_id,
                        SessionMenuAnchor::Pointer(event.position),
                        window,
                        cx,
                    );
                }),
            );
        let pill = sidebar_row(nesting.depth, marker)
            .py(px((SIDEBAR_ROW_HEIGHT - SESSION_ROW_LINE_HEIGHT) / 2.0))
            .track_focus(&focus_handle)
            .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
            .when(active, |row| row.bg(p::hover()))
            .group_hover(group_name, |style| style.bg(p::hover()))
            .on_key_down(
                cx.surface_listener(move |shell, event: &KeyDownEvent, window, cx| {
                    let key = event.keystroke.key.to_lowercase();
                    if matches!(key.as_str(), "enter" | "space") {
                        window.prevent_default();
                        cx.stop_propagation();
                        shell.dismiss_sidebar_preview();
                        shell.open_session(keyboard_task_id, keyboard_title.clone(), cx);
                    }
                }),
            )
            .document_child(
                div()
                    .flex()
                    .min_w_0()
                    .flex_1()
                    .items_center()
                    .gap(px(6.0))
                    .document_child(
                        div()
                            .flex()
                            .min_w_0()
                            .flex_1()
                            .flex_col()
                            .document_child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .min_w_0()
                                    .document_child(
                                        div()
                                            .min_w_0()
                                            .ellipsize()
                                            .text_size(px(13.0))
                                            .line_height(px(SESSION_ROW_LINE_HEIGHT))
                                            .when(unread, |title| {
                                                title.font_weight(gpui::FontWeight::SEMIBOLD)
                                            })
                                            .text_color(if task.title.is_empty() {
                                                p::quiet_text()
                                            } else {
                                                p::text()
                                            })
                                            .document_child(if task.title.is_empty() {
                                                self.text(T::SessionUnresolved).to_string()
                                            } else {
                                                task.title.clone()
                                            }),
                                    )
                                    // Where the session runs and its branch sit
                                    // beside the title, so a one-line row keeps them.
                                    .when_some(host_name, |line, host| {
                                        line.document_child(sidebar_row_meta("server", host))
                                    })
                                    .when_some(branch, |line, branch| {
                                        line.document_child(sidebar_row_meta("git-branch", branch))
                                    }),
                            )
                            .when_some(subline, |column, subline| column.document_child(subline)),
                    )
                    // Beside the text column, not inside it: a flex line nested
                    // in that column goes through a zero-width sizing pass and
                    // the title keeps the shape it got there.
                    .children(self.session_delegation_controls(
                        task.id,
                        nesting,
                        running_delegations,
                        row_index,
                        cx,
                    )),
            )
            .document_child(session_row_trailing_slot(trailing));
        session_row_target(target, pill)
    }

    /// A delegating session's controls, as on the left panel and in the edge
    /// list: how many of its delegated sessions run out of view, and the
    /// delegation mark with its direct child count, which folds and unfolds
    /// the whole subtree.
    pub(super) fn session_delegation_controls(
        &self,
        task_id: TaskId,
        nesting: crate::session_rows::SessionNesting,
        running_delegations: usize,
        row_index: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let running_out_of_view =
            running_delegations.saturating_sub(nesting.shown_running_children);
        if running_out_of_view == 0 && nesting.direct_child_count == 0 {
            return None;
        }
        let nested_toggle_label = if nesting.expanded {
            self.text(T::CollapseDelegations).to_string()
        } else {
            self.text_with(
                T::ExpandDelegations,
                &[("count", &nesting.direct_child_count.to_string())],
            )
        };
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.0))
                .when(running_out_of_view > 0, |line| {
                    line.document_child(
                        div()
                            .id(("sidebar-running-delegations", row_index))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(2.0))
                            .text_size(px(12.0))
                            .text_color(p::quiet_text())
                            .tooltip_text(
                                cx,
                                self.text_with(
                                    T::RunningDelegations,
                                    &[("count", &running_out_of_view.to_string())],
                                ),
                                ui_core::MOTION.tooltip_delay,
                            )
                            .document_child(icon("hourglass", 12.0, p::quiet_text()))
                            .document_child(running_out_of_view.to_string()),
                    )
                })
                .when(nesting.direct_child_count > 0, |line| {
                    line.document_child(
                        div()
                            .id((
                                // Per state: a hovering tooltip must not keep
                                // the label of the other one.
                                if nesting.expanded {
                                    "sidebar-session-nested-expanded"
                                } else {
                                    "sidebar-session-nested-collapsed"
                                },
                                row_index,
                            ))
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(18.0))
                            .pl(px(6.0))
                            .pr(px(4.0))
                            .gap(px(1.0))
                            .rounded_full()
                            .text_size(px(12.0))
                            .text_color(p::blue())
                            .hover(|style| style.bg(p::row_action_hover()))
                            .tooltip_text(cx, nested_toggle_label, ui_core::MOTION.tooltip_delay)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.surface_listener(
                                move |shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        shell.toggle_delegation_nesting(task_id, cx);
                                    }
                                },
                            ))
                            .document_child(icon("send", 11.0, p::blue()))
                            .document_child(
                                div()
                                    .pl(px(2.0))
                                    .document_child(nesting.direct_child_count.to_string()),
                            )
                            .document_child(icon(
                                if nesting.expanded {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                12.0,
                                p::quiet_text(),
                            )),
                    )
                })
                .into_any_element(),
        )
    }

    /// The control under a long session list: it counts the hidden rows while
    /// folded and offers to fold them back once unfolded.
    pub(super) fn sidebar_session_fold_row(
        &self,
        key: SidebarFoldKey,
        hidden_count: usize,
        unfolded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus_handle = self
            .conversation_views
            .sidebar_fold_focus_handles
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let label = if unfolded {
            self.text(T::ShowFewerSessions).to_string()
        } else {
            self.text_with(T::ShowMoreSessions, &[("count", &hidden_count.to_string())])
        };
        let group_name = SharedString::from(format!("sidebar-session-fold-{key:?}"));
        let glyph = icon(
            if unfolded { "chevron-up" } else { "ellipsis" },
            14.0,
            p::quiet_text(),
        )
        .group_hover(group_name.clone(), |style| style.text_color(p::tree_text()));
        div()
            .flex_none()
            .pb(px(SIDEBAR_ROW_GAP))
            .document_child(
                sidebar_row(0, glyph)
                    .id(group_name.clone())
                    .group(group_name.clone())
                    .h(px(SIDEBAR_ROW_HEIGHT))
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .line_height(px(20.0))
                    .text_color(p::quiet_text())
                    .track_focus(&focus_handle)
                    .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                    .hover(|style| style.bg(p::hover()).text_color(p::tree_text()))
                    .on_key_down(cx.surface_listener(
                        move |shell, event: &KeyDownEvent, window, cx| {
                            let key_name = event.keystroke.key.to_lowercase();
                            if matches!(key_name.as_str(), "enter" | "space") {
                                window.prevent_default();
                                cx.stop_propagation();
                                shell.toggle_session_list_fold(key, cx);
                            }
                        },
                    ))
                    .on_click(
                        cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                shell.toggle_session_list_fold(key, cx);
                            }
                        }),
                    )
                    .document_child(div().min_w_0().ellipsize().document_child(label)),
            )
            .into_any_element()
    }

    pub(super) fn workspace_landing_in_progress(&self) -> bool {
        crate::workspace_shell::landing_shows_progress(
            self.startup_workspace_resolved,
            self.settings_state.onboarding.open,
            self.project_open_pending.is_some(),
        )
    }

    fn workspace_landing(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.workspace_landing_in_progress() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .document_child(crate::icons::spinner(20.0, p::muted()))
                .into_any_element();
        }
        let focus = self.header_focus_handle("landing-open-folder".into(), cx);
        self.laid_out_for(
            vec!["workspace.landing".into()],
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .document_child(
                    div()
                        .w(px(384.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(24.0))
                        .document_child(crate::icons::chro_symbol(48.0))
                        .document_child(
                            div()
                                .text_size(px(16.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .document_child(self.text(T::WorkspaceOpenTitle)),
                        )
                        .document_child(
                            div()
                                .text_size(px(14.0))
                                .text_color(p::muted())
                                .document_child(self.text(T::WorkspaceOpenDescription)),
                        )
                        .document_child(
                            self.laid_out_for(
                                vec!["workspace.open-folder".into()],
                                div()
                                    .id("landing-open-folder")
                                    .track_focus(&focus)
                                    .w_full()
                                    .h(px(40.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.0))
                                    .bg(p::blue())
                                    .text_color(p::primary_foreground())
                                    .cursor_pointer()
                                    .on_click(cx.listener(|shell, _event, _window, cx| {
                                        shell.choose_workspace_folder(cx)
                                    }))
                                    .document_child(self.text(T::WorkspaceOpenFolder)),
                            ),
                        )
                        .when_some(self.project_open_error.clone(), |body, error| {
                            body.document_child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p::error_text())
                                    .document_child(error),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    pub(super) fn center(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.workspace.active_project().is_none() {
            return self.workspace_landing(cx);
        }
        let root = self.workspace.layout.root.clone();
        self.render_pane_node(&root, cx)
    }

    fn dock_visibility_region(
        &self,
        side: DockSide,
        width: f32,
        collapsed: bool,
        transition: Option<DockVisibilityTransition>,
        content: AnyElement,
    ) -> AnyElement {
        let region = div()
            .relative()
            .h_full()
            .flex_none()
            .min_w_0()
            .document_child(content);
        let Some(transition) = transition else {
            return region
                .w(px(if collapsed { 0.0 } else { width }))
                .when(collapsed, |region| region.overflow_hidden().opacity(0.0))
                .into_any_element();
        };
        let (from_width, to_width, from_opacity, to_opacity) = if transition.collapsed {
            (width, 0.0, 1.0, 0.0)
        } else {
            (0.0, width, 0.0, 1.0)
        };
        region
            .overflow_hidden()
            .w(px(to_width))
            .with_animation(
                SharedString::from(format!(
                    "dock-visibility-{side:?}-{}",
                    transition.generation
                )),
                Animation::new(Duration::from_millis(DOCK_VISIBILITY_MS))
                    .with_easing(tailwind_ease_out),
                move |region, progress| {
                    region
                        .w(px(from_width + (to_width - from_width) * progress))
                        .opacity(from_opacity + (to_opacity - from_opacity) * progress)
                },
            )
            .into_any_element()
    }

    pub(super) fn animated_left_dock(&self, cx: &mut Context<Self>) -> AnyElement {
        self.dock_visibility_region(
            DockSide::Left,
            self.workspace.chrome.left_dock.width,
            self.pane_maximized || self.workspace.chrome.left_dock.collapsed,
            if self.pane_maximized {
                None
            } else {
                self.left_dock_transition
            },
            self.region(
                regions::Region::Sidebar,
                gpui::StyleRefinement::default().size_full(),
                cx,
            ),
        )
    }

    pub(super) fn animated_right_dock(
        &self,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.dock_visibility_region(
            DockSide::Right,
            self.workspace.chrome.right_dock.width,
            self.pane_maximized || self.workspace.chrome.right_dock.collapsed,
            if self.pane_maximized {
                None
            } else {
                self.right_dock_transition
            },
            self.region(
                regions::Region::RightDock,
                gpui::StyleRefinement::default().size_full(),
                cx,
            ),
        )
    }

    pub(super) fn render_pane_node(&self, node: &PaneNode, cx: &mut Context<Self>) -> AnyElement {
        match node {
            PaneNode::Leaf(leaf) => self.render_pane(leaf, cx),
            PaneNode::Split(split) => {
                let first = self.render_pane_node(&split.children[0], cx);
                let second = self.render_pane_node(&split.children[1], cx);
                let sizes = polish::pane_split_sizes(
                    split,
                    self.workspace.layout.focused_pane_id,
                    self.pane_maximized,
                );
                let first_fraction = sizes[0] / 100.0;
                let second_fraction = sizes[1] / 100.0;
                let mut container = div().flex().size_full().min_w_0().min_h_0();
                container = match split.direction {
                    SplitDirection::Horizontal => container.flex_row(),
                    SplitDirection::Vertical => container.flex_col(),
                };
                container
                    .document_child(
                        div()
                            .min_w_0()
                            .min_h_0()
                            .when(split.direction == SplitDirection::Horizontal, |element| {
                                element.w(relative(first_fraction)).h_full()
                            })
                            .when(split.direction == SplitDirection::Vertical, |element| {
                                element.h(relative(first_fraction)).w_full()
                            })
                            .when(first_fraction == 0.0, |element| element.hidden())
                            .document_child(first),
                    )
                    .when(!self.pane_maximized, |container| {
                        container.document_child(self.split_resize_handle(split, cx))
                    })
                    .document_child(
                        div()
                            .min_w_0()
                            .min_h_0()
                            .when(split.direction == SplitDirection::Horizontal, |element| {
                                element.w(relative(second_fraction)).h_full()
                            })
                            .when(split.direction == SplitDirection::Vertical, |element| {
                                element.h(relative(second_fraction)).w_full()
                            })
                            .when(second_fraction == 0.0, |element| element.hidden())
                            .document_child(second),
                    )
                    .into_any_element()
            }
        }
    }

    pub(super) fn tab_strip_placement(&self) -> crate::workspace_shell::TabStripPlacement {
        crate::workspace_shell::tab_strip_placement(
            matches!(self.workspace.layout.root, PaneNode::Leaf(_)),
            self.pane_maximized,
        )
    }

    /// The pane whose tabs sit in the title bar, when one does.
    pub(super) fn title_bar_leaf(&self) -> Option<&PaneLeaf> {
        (self.workspace.active_project().is_some()
            && self.tab_strip_placement() == crate::workspace_shell::TabStripPlacement::TitleBar)
            .then(|| self.workspace.layout.focused_leaf())
    }

    /// A pane's tabs; in the title bar each takes `segment` width.
    fn pane_tab_chips(
        &self,
        leaf: &PaneLeaf,
        segment: Option<f32>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        leaf.tabs
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, tab)| self.tab_chip(leaf.id, index, tab, segment, cx))
            .collect()
    }

    /// The new-session button after a pane's tabs, also a drop target for
    /// appending a dragged tab.
    fn new_tab_button(&self, leaf: &PaneLeaf, cx: &mut Context<Self>) -> AnyElement {
        let pane_id = leaf.id;
        let end_index = leaf.tabs.len();
        div()
            .id(SharedString::from(format!("new-tab-{pane_id}")))
            .ml(px(2.0))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(titlebar::BUTTON + 2.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(|style| style.bg(p::hover()))
            .active(|style| style.bg(p::pressed()))
            .tooltip_text(cx, self.text(T::NewSession), ui_core::MOTION.tooltip_delay)
            .drag_over::<TabDrag>(|style, _drag, _window, _cx| style.bg(p::primary_alpha(0.12)))
            .on_drop(
                cx.surface_listener(move |shell, drag: &TabDrag, _window, cx| {
                    shell.drop_tab(drag.tab_id, pane_id, Some(end_index), DropEdge::Center, cx)
                }),
            )
            .on_click(
                cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                    if event.standard_click() {
                        shell.open_new_session_in_pane(pane_id, cx);
                    }
                }),
            )
            .document_child(icon("plus", 15.0, p::muted()))
            .into_any_element()
    }

    fn pane_maximize_button(&self, pane_id: PaneId, cx: &mut Context<Self>) -> AnyElement {
        self.laid_out_for(
            vec![format!("pane.maximize:{pane_id}")],
            div()
                .id(SharedString::from(format!("pane-maximize-{pane_id}")))
                .size(px(titlebar::BUTTON + 2.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()))
                .tooltip_text(
                    cx,
                    format!(
                        "{} ({}Shift+Enter)",
                        self.text(if self.pane_maximized {
                            T::PaneRestore
                        } else {
                            T::PaneMaximize
                        }),
                        if self.platform() == ui_core::host::Platform::Mac {
                            "⌘"
                        } else {
                            "Ctrl+"
                        }
                    ),
                    ui_core::MOTION.tooltip_delay,
                )
                .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                    shell.focus_pane(pane_id, cx);
                    shell.toggle_pane_maximized(cx);
                    cx.notify();
                }))
                .child(icon(
                    if self.pane_maximized {
                        "minimize-2"
                    } else {
                        "maximize-2"
                    },
                    14.0,
                    p::muted(),
                ))
                .into_any_element(),
        )
    }

    /// The title bar copy of the sole visible pane's tab strip: a rounded
    /// track of equal segments with one selected pill that slides between
    /// them. The track holds tabs only; the free title bar beside it stays a
    /// window drag region, and the track occludes the region under itself.
    pub(super) fn title_bar_tabs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let leaf = self.title_bar_leaf()?.clone();
        let lane = self.title_bar_lane.get()?;
        let card_left = if titlebar::left_hidden(
            self.workspace.chrome.left_dock.collapsed,
            self.pane_maximized,
        ) {
            PANE_GAP
        } else {
            self.workspace.chrome.left_dock.width + PANE_GAP * 2.0
        };
        let (left, width) = titlebar::tab_lane(lane.0, lane.1, card_left)?;
        let pane_id = leaf.id;
        let count = leaf.tabs.len();
        let track = titlebar::TabTrack::new(width, count);
        let selected = leaf
            .tabs
            .iter()
            .position(|tab| Some(tab.id) == leaf.active_tab_id);
        let motion = titlebar::TAB_SELECTION_MOTION;
        let pill = selected.map(|index| {
            div()
                .absolute()
                .top(px(titlebar::TAB_TRACK_INSET))
                .h(px(titlebar::TAB_SEGMENT_HEIGHT))
                .rounded_full()
                .bg(titlebar::tab_pill())
                .shadow(titlebar::tab_pill_shadow())
                .tween_values(
                    "tab-selection",
                    [track.segment_left(index), track.segment],
                    motion,
                    |pill, [left, width]| pill.left(px(left)).w(px(width)),
                )
        });
        let separators = (0..count.saturating_sub(1)).map(|index| {
            div()
                .absolute()
                .left(px(track.segment_left(index + 1) - 0.5))
                .top(px((titlebar::TAB_TRACK_HEIGHT
                    - titlebar::TAB_SEPARATOR_HEIGHT)
                    / 2.0))
                .w(px(1.0))
                .h(px(titlebar::TAB_SEPARATOR_HEIGHT))
                .bg(titlebar::tab_separator())
                .tween_with(
                    SharedString::from(format!("tab-separator-{index}")),
                    if titlebar::tab_separator_visible(index, count, selected) {
                        1.0
                    } else {
                        0.0
                    },
                    motion,
                    |separator, opacity| separator.opacity(opacity),
                )
        });
        Some(
            div()
                .absolute()
                .top_0()
                .left(px(left))
                .h(px(TOP_BAR_HEIGHT))
                .max_w(px(width))
                .flex()
                .items_center()
                .child(
                    div()
                        .id(SharedString::from(format!("tab-bar-{pane_id}")))
                        .occlude()
                        .flex_none()
                        .w(px(track.width))
                        .h(px(titlebar::TAB_TRACK_HEIGHT))
                        .rounded_full()
                        .bg(titlebar::tab_track())
                        .horizontal_scroll()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.surface_listener(
                                move |shell, _event: &MouseDownEvent, _window, cx| {
                                    shell.focus_pane(pane_id, cx)
                                },
                            ),
                        )
                        .child(
                            div()
                                .relative()
                                .w(px(track.content))
                                .h_full()
                                .children(pill)
                                .children(separators)
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(titlebar::TAB_TRACK_INSET))
                                        .left(px(titlebar::TAB_TRACK_INSET))
                                        .flex()
                                        .children(self.pane_tab_chips(
                                            &leaf,
                                            Some(track.segment),
                                            cx,
                                        )),
                                ),
                        ),
                )
                .child(
                    div()
                        .occlude()
                        .flex()
                        .items_center()
                        .gap(px(titlebar::GAP))
                        .pl(px(titlebar::GAP))
                        .child(self.new_tab_button(&leaf, cx))
                        .child(self.pane_maximize_button(pane_id, cx)),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_pane(&self, leaf: &PaneLeaf, cx: &mut Context<Self>) -> AnyElement {
        let pane_id = leaf.id;
        let end_index = leaf.tabs.len();
        let in_card = self.tab_strip_placement() == crate::workspace_shell::TabStripPlacement::Card;
        let card_strip = in_card.then(|| {
            div()
                .id(SharedString::from(format!("tab-bar-{pane_id}")))
                .h(px(TAB_BAR_HEIGHT))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(2.0))
                .pr(px(4.0))
                .drag_over::<TabDrag>(|style, _drag, _window, _cx| style.bg(p::primary_alpha(0.08)))
                .on_drop(
                    cx.surface_listener(move |shell, drag: &TabDrag, _window, cx| {
                        shell.drop_tab(drag.tab_id, pane_id, Some(end_index), DropEdge::Center, cx)
                    }),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("tab-scroll-{pane_id}")))
                        .min_w_0()
                        .h_full()
                        .px(px(TAB_SHADOW_ROOM))
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .horizontal_scroll()
                        .children(self.pane_tab_chips(leaf, None, cx))
                        .child(self.new_tab_button(leaf, cx)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("tab-drop-end-{pane_id}")))
                        .h_full()
                        .min_w(px(24.0))
                        .flex_1()
                        .on_click(cx.surface_listener(
                            move |shell, event: &ClickEvent, _window, cx| {
                                if event.standard_click() && event.click_count() == 2 {
                                    shell.open_new_session_in_pane(pane_id, cx);
                                }
                            },
                        )),
                )
                .child(self.pane_maximize_button(pane_id, cx))
        });

        let active = leaf
            .active_tab()
            .or_else(|| self.empty_pane_drafts.get(&leaf.id))
            .cloned();
        div()
            .relative()
            .min_w_0()
            .min_h_0()
            .size_full()
            .flex()
            .flex_col()
            .document_child(
                div()
                    .flex_1()
                    .min_h_0()
                    // No `min_w_0` here: the card already clips
                    // (`overflow_hidden`), so wide content cannot push the pane
                    // open either way. Stating the zero minimum explicitly
                    // instead sends this whole subtree through a zero-width
                    // sizing pass, and a text layout inside a nested
                    // `flex_1 + min_w_0` column keeps the wraps it shaped during
                    // that pass. Markdown list rows then paint one character
                    // per line, on top of the rows below them.
                    .relative()
                    .flex()
                    .flex_col()
                    .rounded(px(PANE_CARD_RADIUS))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .overflow_hidden()
                    .id(SharedString::from(format!("pane-body-{pane_id}")))
                    .capture_any_mouse_down(cx.listener(
                        move |shell, event: &MouseDownEvent, _window, cx| {
                            if event.button == MouseButton::Left {
                                shell.focus_pane(pane_id, cx);
                            }
                        },
                    ))
                    .when_some(card_strip, |card, strip| card.document_child(strip))
                    .document_child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .document_child(self.pane_content(active.as_ref(), cx))
                            .children(self.pane_drop_zones(leaf.id, cx)),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn tab_display_title(&self, tab: &Tab) -> String {
        if matches!(tab.kind, TabKind::Overview) {
            self.text(T::HomeTitle).into()
        } else if matches!(tab.kind, TabKind::Automations) {
            self.text(T::AutomationsTitle).into()
        } else {
            tab.title.clone()
        }
    }

    pub(super) fn tab_chip(
        &self,
        pane_id: PaneId,
        tab_index: usize,
        tab: Tab,
        segment: Option<f32>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut tab = tab;
        tab.title = self.tab_display_title(&tab);
        let active = self
            .workspace
            .layout
            .root
            .find_leaf_for_render(pane_id)
            .is_some_and(|leaf| leaf.active_tab_id == Some(tab.id));
        let tab_id = tab.id;
        let pinned = tab.pinned;
        let tooltip = match &tab.kind {
            TabKind::File { path, .. } => path.clone(),
            _ => tab.title.clone(),
        };
        let close = cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
            if !event.standard_click() {
                return;
            }
            cx.stop_propagation();
            shell.close_tab(tab_id, cx);
        });
        let (is_session_tab, session_agent) = match &tab.kind {
            TabKind::Session {
                task_id: Some(task_id),
                ..
            } => (
                true,
                self.sessions
                    .read(cx)
                    .backend_task(*task_id)
                    .and_then(|task| task.last_executor.clone()),
            ),
            TabKind::Session { task_id: None, .. } => (true, None),
            _ => (false, None),
        };
        let leading_mark = if is_session_tab {
            agent_logo(
                session_agent.as_deref(),
                14.0,
                if active { p::text() } else { p::muted() },
            )
        } else {
            tab.icon_name
                .as_deref()
                .or_else(|| tab.kind.icon_name())
                .map(|name| {
                    icon(name, 14.0, if active { p::text() } else { p::muted() }).into_any_element()
                })
        };
        let dirty = tab.dirty;
        let loading = tab.loading
            || crate::workspace_shell::session_tab_running(
                &tab.kind,
                self.sessions
                    .read(cx)
                    .backend_tasks()
                    .iter()
                    .filter(|task| self.session_activity(task, cx).is_busy())
                    .map(|task| task.id),
            );
        let drag = TabDrag {
            tab_id,
            title: tab.title.clone(),
            position: Point::default(),
        };

        let in_title_bar = segment.is_some();
        let pane_focused = pane_id == self.workspace.layout.focused_pane_id;
        let title_task = match &tab.kind {
            TabKind::Session {
                task_id: Some(task_id),
                ..
            } => Some(*task_id),
            _ => None,
        };
        let select = cx.surface_listener(move |shell, event: &ClickEvent, window, cx| {
            if event.is_right_click() {
                shell.open_tab_context_menu(tab_id, pane_id, pinned, event.position(), window, cx);
            } else if event.standard_click() {
                shell.tab_context_menu = None;
                shell.activate_tab(pane_id, tab_id, cx);
                // Double-click renames in the session's header row.
                if event.click_count() == 2 {
                    if let Some(task_id) = title_task {
                        shell.begin_title_edit(task_id, window, cx);
                    }
                }
            }
        });
        let status = if loading {
            Some(crate::icons::spinner(12.0, p::blue()).into_any_element())
        } else if dirty {
            Some(
                div()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(p::muted())
                    .into_any_element(),
            )
        } else if pinned {
            Some(icon("pin", 11.0, p::muted()).into_any_element())
        } else {
            None
        };
        // The title bar's selected pill is the track's sliding layer; inside
        // a focused card the selected tab is a quiet tint, and bold text only
        // in an unfocused card.
        let tinted = active && !in_title_bar && pane_focused;
        let bold = active && !in_title_bar && !pane_focused;
        let close_visible_padding = if pinned { 6.0 } else { 26.0 };

        let tab_group = SharedString::from(format!("tab-{tab_id}"));
        self.laid_out_for(
            vec![format!("tab.activate:{tab_id}")],
            div()
                .id(tab_group.clone())
                .group(tab_group.clone())
                .relative()
                .flex()
                .items_center()
                .gap(px(7.0))
                .map(|element| match segment {
                    Some(width) => element
                        .flex_none()
                        .w(px(width))
                        .h(px(titlebar::TAB_SEGMENT_HEIGHT))
                        .pl(px(12.0))
                        .rounded_full()
                        .text_size(px(13.0)),
                    None => element
                        .h(px(TAB_HEIGHT))
                        .min_w(px(TAB_MIN_WIDTH))
                        .max_w(px(TAB_MAX_WIDTH))
                        .pl(px(9.0))
                        .rounded(px(7.0))
                        .text_size(px(12.0)),
                })
                .pr(px(if active { close_visible_padding } else { 6.0 }))
                .cursor_pointer()
                .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
                .text_color(if active { p::text() } else { p::muted() })
                .when(tinted, |element| element.bg(titlebar::surface()))
                .when(bold, |element| {
                    element.font_weight(gpui::FontWeight::MEDIUM)
                })
                .when(!active, |element| {
                    element
                        .hover(|style| {
                            style
                                .bg(if in_title_bar {
                                    titlebar::tab_hover()
                                } else {
                                    p::hover()
                                })
                                .text_color(p::text())
                        })
                        .active(|style| style.bg(p::pressed()))
                        .group_hover(tab_group.clone(), |style| {
                            style.pr(px(close_visible_padding))
                        })
                })
                .drag_over::<TabDrag>(|style, _drag, _window, _cx| style.bg(p::primary_alpha(0.12)))
                .on_drop(
                    cx.surface_listener(move |shell, drag: &TabDrag, _window, cx| {
                        shell.drop_tab(drag.tab_id, pane_id, Some(tab_index), DropEdge::Center, cx)
                    }),
                )
                .on_drag(drag, |drag: &TabDrag, position, _window, cx| {
                    let mut preview = drag.clone();
                    preview.position = position;
                    cx.new(|_| preview)
                })
                .on_click(select)
                .on_mouse_down(
                    MouseButton::Right,
                    cx.surface_listener(move |shell, event: &MouseDownEvent, window, cx| {
                        shell.open_tab_context_menu(
                            tab_id,
                            pane_id,
                            pinned,
                            event.position,
                            window,
                            cx,
                        );
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.surface_listener(move |shell, _event: &MouseDownEvent, _window, cx| {
                        shell.close_tab(tab_id, cx)
                    }),
                )
                .when_some(leading_mark, |element, mark| element.document_child(mark))
                .document_child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .document_child(tab.title),
                )
                // Running, unsaved and pinned share one slot that hover never hides.
                .when_some(status, |element, status| {
                    element.document_child(
                        div()
                            .flex_none()
                            .size(px(12.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .document_child(status),
                    )
                })
                .when(!pinned, |element| {
                    element.document_child(
                        self.laid_out_for(
                            vec![format!("tab.close:{tab_id}")],
                            div()
                                .id(SharedString::from(format!("close-tab-{tab_id}")))
                                .when(crate::motion::reduced_motion(), |close| {
                                    close.state_transition(gpui::StateTransition::none())
                                })
                                .absolute()
                                .right(px(4.0))
                                .top(px((if in_title_bar {
                                    titlebar::TAB_SEGMENT_HEIGHT
                                } else {
                                    TAB_HEIGHT
                                } - 18.0)
                                    / 2.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(18.0))
                                .rounded(px(4.0))
                                // Shown on the selected tab and on hover. Pointer-only:
                                // the tab itself is the keyboard stop.
                                .tab_stop(false)
                                .opacity(if active { 0.7 } else { 0.0 })
                                .group_hover(tab_group, |style| style.opacity(1.0))
                                .hover(|style| style.opacity(1.0).bg(p::pressed()))
                                .on_click(close)
                                .document_child(icon("x", 12.0, p::muted())),
                        ),
                    )
                })
                .into_any_element(),
        )
    }

    pub(super) fn diff_list_state(
        &self,
        scope: backend_protocol::GitScope,
        item_count: usize,
    ) -> ListState {
        let mut states = self.diff_list_states.borrow_mut();
        let state = states
            .entry(scope)
            .or_insert_with(|| ListState::new(item_count, ListAlignment::Top, px(120.0)));
        if state.item_count() != item_count {
            state.reset(item_count);
        }
        state.clone()
    }

    pub(super) fn review_diff_entries(
        store: &ReviewStore,
        scope: backend_protocol::GitScope,
    ) -> &[backend_protocol::WorkingDiffEntry] {
        store
            .state(scope)
            .map_or(&[], |review| review.diff_entries(scope))
    }

    /// Keeps each diff list's row heights for the rows a review change left
    /// as they were. `replaced` holds each changed repository with the state
    /// it replaced.
    pub(super) fn sync_diff_list_states(
        &self,
        replaced: &[(
            backend_protocol::GitScope,
            Arc<crate::review_state::RepositoryReviewState>,
        )],
        cx: &App,
    ) {
        let states = self.diff_list_states.borrow();
        for (scope, previous) in replaced {
            let Some(state) = states.get(scope) else {
                continue;
            };
            let previous = previous.diff_entries(*scope);
            let incoming =
                Self::review_diff_entries(self.workspace_store.read(cx).reviews(), *scope);
            let same_keys = previous.len() == incoming.len()
                && previous
                    .iter()
                    .zip(incoming)
                    .all(|(left, right)| left.path == right.path);
            if !same_keys {
                state.reset(incoming.len());
                continue;
            }
            for (index, (left, right)) in previous.iter().zip(incoming).enumerate() {
                if left != right {
                    state.splice(index..index + 1, 1);
                }
            }
        }
    }

    pub(super) fn review_diff_card(
        &self,
        scope: backend_protocol::GitScope,
        index: usize,
        entry: backend_protocol::WorkingDiffEntry,
        split: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = self
            .expanded_diff_files
            .contains(&(scope, entry.path.clone()));
        let path = entry.path.clone();
        let toggle_path = path.clone();
        let is_image = is_diff_image_path(&path);
        let additions = entry.diff.additions.unwrap_or(0);
        let deletions = entry.diff.deletions.unwrap_or(0);
        let comment_count = self.review_drafts.count_in(scope, &path);
        let body = expanded.then(|| {
            if is_image {
                let content = match scope {
                    _ if entry.diff.change == backend_protocol::DiffChangeKind::Deleted => {
                        div()
                            .py(px(32.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .document_child(self.ui_label(
                                "Binary file deleted.",
                                "バイナリファイルを削除しました。",
                            ))
                            .into_any_element()
                    }
                    _ => crate::services::backend::resource_path(|origin| {
                        backend_protocol::client::scoped_binary_file_url(origin, scope, &entry.path)
                    })
                    .map(|url| {
                        let failure = self.text(T::DiffImageFailed).to_string();
                        // Only a change to the file's bytes reloads the image;
                        // while the new bytes load the previous image stays.
                        let revision = entry
                            .diff
                            .content_signature
                            .as_deref()
                            .map_or(0, stable_text_hash);
                        div()
                            .p(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(p::hover())
                            .document_child(
                                crate::user_images::backend_img(url)
                                    .with_fallback(move || {
                                        div()
                                            .p(px(16.0))
                                            .text_color(p::muted())
                                            .child(failure.clone())
                                            .into_any_element()
                                    })
                                    .max_w_full()
                                    .max_h(px(400.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .object_fit(ObjectFit::Contain)
                                    .revision(revision)
                                    .live()
                                    .id(SharedString::from(format!(
                                        "diff-image-{}-{}",
                                        review_scope_key(scope),
                                        entry.path
                                    ))),
                            )
                            .into_any_element()
                    })
                    .unwrap_or_else(|| {
                        div()
                            .py(px(32.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .document_child(self.text(T::DiffImageFailed))
                            .into_any_element()
                    }),
                };
                return div()
                    .border_t_1()
                    .border_color(p::card_border())
                    .document_child(content)
                    .into_any_element();
            }
            let model = self
                .diff_render_cache
                .borrow_mut()
                .get(&entry, p::is_dark());
            match &model.policy {
                crate::diff_model::DiffRenderPolicy::Inline(_) => {
                    self.virtual_diff_body(scope, &path, model.clone(), split, cx)
                }
                policy => {
                    let message = match policy {
                        crate::diff_model::DiffRenderPolicy::Equal => {
                            if entry.diff.change == backend_protocol::DiffChangeKind::Renamed {
                                self.ui_label(
                                    "File renamed with no content changes.",
                                    "ファイル名のみ変更しました。",
                                )
                            } else {
                                self.ui_label(
                                    "No content changes to display.",
                                    "内容に変更はありません。",
                                )
                            }
                        }
                        crate::diff_model::DiffRenderPolicy::Binary => self
                            .ui_label("Binary file changed.", "バイナリファイルを変更しました。"),
                        crate::diff_model::DiffRenderPolicy::Omitted
                        | crate::diff_model::DiffRenderPolicy::TooLarge => self.ui_label(
                            "Content omitted due to file size. Open in editor to view.",
                            "ファイルが大きいため内容を省略しました。エディタで開いてください。",
                        ),
                        crate::diff_model::DiffRenderPolicy::Inline(_) => unreachable!(),
                    };
                    div()
                        .border_t_1()
                        .border_color(p::card_border())
                        .px(px(14.0))
                        .py(px(12.0))
                        .font_family(p::MONO_FONT)
                        .text_size(px(11.0))
                        .text_color(p::muted())
                        .document_child(message)
                        .into_any_element()
                }
            }
        });
        div()
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .document_child(
                div()
                    .id(SharedString::from(format!(
                        "diff-card-{}-{path}",
                        review_scope_key(scope)
                    )))
                    .h(px(42.0))
                    .px(px(11.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                        let key = (scope, toggle_path.clone());
                        if !shell.expanded_diff_files.remove(&key) {
                            shell.expanded_diff_files.insert(key);
                        }
                        if let Some(state) = shell.diff_list_states.borrow().get(&scope) {
                            state.splice(index..index + 1, 1);
                        }
                        cx.notify();
                    }))
                    .document_child(crate::icons::disclosure_chevron(
                        expanded,
                        13.0,
                        p::muted(),
                        crate::motion::Motion::new(150, crate::motion::ui_standard_ease),
                    ))
                    .document_child(icon(
                        if is_image { "image" } else { "file-text" },
                        13.0,
                        p::muted(),
                    ))
                    .document_child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .font_family(p::MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .document_child(path),
                    )
                    .children(self.review_count_badge(comment_count))
                    .when(is_image, |header| {
                        header.document_child(
                            div()
                                .text_size(px(11.0))
                                .text_color(p::muted())
                                .document_child(self.ui_label("Binary", "バイナリ")),
                        )
                    })
                    .when(!is_image, |header| {
                        header
                            .document_child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p::added())
                                    .document_child(format!("+{additions}")),
                            )
                            .document_child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p::deleted())
                                    .document_child(format!("-{deletions}")),
                            )
                    })
                    .when(!self.is_edge(), |header| {
                        header.children(self.review_diff_card_actions(scope, &entry, cx))
                    }),
            )
            .when_some(body, |card, body| card.document_child(body))
            .into_any_element()
    }

    pub(super) fn review_diff_panel(
        &self,
        scope: backend_protocol::GitScope,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let review = self.workspace_store.read(cx).reviews().shared_state(scope);
        let diffs = review.diff_entries(scope);
        let additions = diffs
            .iter()
            .map(|entry| entry.diff.additions.unwrap_or(0))
            .sum::<usize>();
        let deletions = diffs
            .iter()
            .map(|entry| entry.diff.deletions.unwrap_or(0))
            .sum::<usize>();
        let split = !self.unified_diff_scopes.contains(&scope);
        let diff_count = diffs.len();
        let list_state = self.diff_list_state(scope, diff_count);
        let list_items = review.clone();
        let list_shell = cx.weak_entity();
        let scroll_shell = cx.weak_entity();
        let pointer_shell = cx.weak_entity();
        let all_collapsed = diffs.iter().all(|entry| {
            !self
                .expanded_diff_files
                .contains(&(scope, entry.path.clone()))
        });
        let paths = diffs
            .iter()
            .take(20)
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let has_error = review.last_error.is_some() || review.live_diff_error.is_some();
        let close_tab = self
            .active_surface_tab()
            .filter(|tab| matches!(tab.kind, TabKind::Diff { .. } | TabKind::ProjectDiff { .. }))
            .map(|tab| tab.id);
        let refresh_scope = scope;
        let review_tray = self.review_draft_tray(scope, cx);
        div()
            .id(SharedString::from(format!(
                "diff-panel-{}",
                review_scope_key(scope)
            )))
            .track_focus(&self.review_panel_focus)
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(p::card_bg())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|shell, _event, window, cx| {
                    if !shell.review_panel_focus.contains_focused(window, cx) {
                        shell.review_panel_focus.focus(window, cx);
                    }
                }),
            )
            .on_key_down(cx.listener(move |shell, event: &KeyDownEvent, window, cx| {
                let keystroke = &event.keystroke;
                if keystroke.key == "enter"
                    && keystroke.modifiers.secondary(cx)
                    && shell.review_composer.is_none()
                    && !shell.review_drafts.comments(scope).is_empty()
                {
                    shell.send_review_drafts(scope, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .document_child(
                div()
                    .h(px(44.0))
                    .flex_none()
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .document_child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .document_child(if self.locale() == Locale::Ja {
                                format!("変更したファイル {} 件", diffs.len())
                            } else {
                                format!(
                                    "{} file{} changed",
                                    diffs.len(),
                                    if diffs.len() == 1 { "" } else { "s" }
                                )
                            })
                            .document_child(
                                div()
                                    .text_color(p::added())
                                    .document_child(format!("+{additions}")),
                            )
                            .document_child(
                                div()
                                    .text_color(p::deleted())
                                    .document_child(format!("-{deletions}")),
                            ),
                    )
                    .document_child(diff_mode_button(scope, false, !split, self.locale(), cx))
                    .document_child(diff_mode_button(scope, true, split, self.locale(), cx))
                    .document_child(
                        div()
                            .id(SharedString::from(format!(
                                "diff-expand-all-{}",
                                review_scope_key(scope)
                            )))
                            .px(px(7.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .text_size(px(10.5))
                            .text_color(p::muted())
                            .hover(|style| style.bg(p::hover()).text_color(p::text()))
                            .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                                shell
                                    .expanded_diff_files
                                    .retain(|(candidate, _)| *candidate != scope);
                                if all_collapsed {
                                    shell
                                        .expanded_diff_files
                                        .extend(paths.iter().cloned().map(|path| (scope, path)));
                                }
                                if let Some(state) = shell.diff_list_states.borrow().get(&scope) {
                                    state.splice(0..diff_count, diff_count);
                                }
                                cx.notify();
                            }))
                            .document_child(if all_collapsed {
                                if diffs.len() > 20 {
                                    self.ui_label("Expand First 20", "先頭の 20 件を展開")
                                } else {
                                    self.ui_label("Expand All", "すべて展開")
                                }
                            } else {
                                self.ui_label("Collapse All", "すべて折りたたむ")
                            }),
                    )
                    .document_child(
                        div()
                            .id(SharedString::from(format!(
                                "diff-refresh-{}",
                                review_scope_key(scope)
                            )))
                            .size(px(27.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(p::hover()))
                            .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                                shell.api.request_review_refresh(
                                    refresh_scope,
                                    crate::review_state::RefreshTrigger::User,
                                );
                                cx.notify();
                            }))
                            .document_child(icon("refresh-cw", 14.0, p::muted())),
                    )
                    .when_some(close_tab, |header, tab_id| {
                        header.child(
                            div()
                                .id("close-diff-panel")
                                .size(px(27.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .tooltip_text(
                                    cx,
                                    self.text(T::CloseDiffViewer),
                                    ui_core::MOTION.tooltip_delay,
                                )
                                .hover(|style| style.bg(p::hover()))
                                .on_click(cx.surface_listener(
                                    move |shell, event: &ClickEvent, _, cx| {
                                        if event.standard_click() {
                                            shell.close_tab(tab_id, cx);
                                        }
                                    },
                                ))
                                .child(icon("x", 14.0, p::muted())),
                        )
                    }),
            )
            .when_some(review.last_error.clone(), |panel, error| {
                panel.document_child(
                    div()
                        .mx(px(12.0))
                        .mt(px(10.0))
                        .p(px(8.0))
                        .rounded(px(6.0))
                        .bg(p::error_bg())
                        .text_size(px(11.0))
                        .text_color(p::error_text())
                        .document_child(error),
                )
            })
            .when_some(review.live_diff_error.clone(), |panel, error| {
                panel.document_child(
                    div()
                        .mx(px(12.0))
                        .mt(px(10.0))
                        .p(px(8.0))
                        .rounded(px(6.0))
                        .bg(p::error_bg())
                        .text_size(px(11.0))
                        .text_color(p::error_text())
                        .document_child(if self.locale() == Locale::Ja {
                            format!("差分の自動更新が止まりました（{error}）")
                        } else {
                            format!("Live diff disconnected: {error}")
                        }),
                )
            })
            .document_child(
                div()
                    .id(SharedString::from(format!(
                        "diff-scroll-{}",
                        review_scope_key(scope)
                    )))
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .on_key_down(cx.listener(move |shell, _event, _window, _cx| {
                        shell.cancel_diff_reveal(scope);
                    }))
                    .on_scroll(move |_event, _window, cx| {
                        let _ = scroll_shell.update(cx, |shell, _cx| {
                            shell.cancel_diff_reveal(scope);
                        });
                    })
                    .on_mouse_down(MouseButton::Left, move |_event, _window, cx| {
                        let _ = pointer_shell.update(cx, |shell, _cx| {
                            shell.cancel_diff_reveal(scope);
                        });
                    })
                    .when(diffs.is_empty() && !has_error, |content| {
                        content.document_child(
                            div()
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.0))
                                .text_color(p::muted())
                                .document_child(
                                    if matches!(scope, backend_protocol::GitScope::Run(_))
                                        && matches!(
                                            review.live_diff_state,
                                            ReviewLiveDiffState::Idle
                                                | ReviewLiveDiffState::Loading
                                        )
                                        || matches!(scope, backend_protocol::GitScope::Project(_))
                                            && review.load_state == ReviewLoadState::Loading
                                    {
                                        self.text(T::DiffViewerLoading)
                                    } else {
                                        self.text(T::DiffViewerEmpty)
                                    },
                                ),
                        )
                    })
                    .when(!diffs.is_empty(), |content| {
                        content.document_child(
                            list(list_state, move |index, _window, cx| {
                                let entry = list_items.diff_entries(scope)[index].clone();
                                list_shell
                                    .update(cx, |shell, cx| {
                                        div()
                                            .px(px(12.0))
                                            .py(px(4.0))
                                            .document_child(
                                                shell.review_diff_card(
                                                    scope, index, entry, split, cx,
                                                ),
                                            )
                                            .into_any_element()
                                    })
                                    .unwrap_or_else(|_| div().into_any_element())
                            })
                            .size_full(),
                        )
                    }),
            )
            .children(review_tray)
            .into_any_element()
    }

    pub(super) fn pane_content(&self, tab: Option<&Tab>, cx: &mut Context<Self>) -> AnyElement {
        match tab.map(|tab| &tab.kind) {
            Some(TabKind::Overview | TabKind::Session { .. }) => {
                let tab = tab.expect("conversation tab must be present");
                if self.tab_shows_conversation(tab, cx) {
                    self.region(regions::Region::Session(tab.id), gpui::StyleRefinement::default().size_full(), cx)
                } else {
                    self.overview_content(tab, cx)
                }
            }
            Some(TabKind::Settings) => {
                let tab_id = tab.expect("settings tab").id;
                let narrow = self.settings_state.settings_narrow.borrow().get(&tab_id).copied().unwrap_or(false);
                let shell = cx.entity().downgrade();
                let measurement = gpui::canvas(move |bounds, window, cx| {
                    let measured = crate::settings_policy::narrow_settings(f32::from(bounds.size.width));
                    if measured != narrow {
                        let shell = shell.clone();
                        window.defer(cx, move |_window, cx| { let _ = shell.update(cx, |shell, cx| {
                            shell.settings_state.settings_narrow.borrow_mut().insert(tab_id, measured); cx.notify();
                        }); });
                    }
                }, |_, _, _, _| {}).absolute().inset_0().into_any_element();
                let font_size_shell = cx.weak_entity();
                let line_height_shell = cx.weak_entity();
                let settings = self.settings.read(cx);
                let (editor, preferences, notifications) = (
                    settings.editor().clone(),
                    settings.preferences().clone(),
                    settings.notifications().clone(),
                );
                let _layout = super::LaidOutScope::enter(&self.painted_accessibility);
                crate::settings_view::settings_pane(
                    &self.surfaces,
                    narrow,
                    self.settings_state.settings_section,
                    self.settings_state.app_settings.appearance.theme,
                    &editor,
                    &preferences,
                    crate::session_preferences::nest_delegations(&self.draft_ui_state),
                    crate::session_icons::enabled(&self.draft_ui_state),
                    crate::session_preferences::inbox_scope(&self.draft_ui_state)
                        == crate::inbox::InboxScope::DecisionsAndResults,
                    &notifications,
                    self.settings_state.settings_menu_open,
                    crate::settings_view::SettingsCallbacks {
                    on_general: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(
                            crate::settings_view::SettingsSection::General,
                            cx,
                        )
                    })),
                    on_appearance: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(
                            crate::settings_view::SettingsSection::Appearance,
                            cx,
                        )
                    })),
                    on_workspace: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(
                            crate::settings_view::SettingsSection::Workspace,
                            cx,
                        )
                    })),
                    on_editor: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(crate::settings_view::SettingsSection::Editor, cx)
                    })),
                    on_notifications: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(
                            crate::settings_view::SettingsSection::Notifications,
                            cx,
                        )
                    })),
                    on_mobile: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(crate::settings_view::SettingsSection::Mobile, cx)
                    })),
                    on_mcp: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(crate::settings_view::SettingsSection::Mcp, cx)
                    })),
                    on_agents: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(
                            crate::settings_view::SettingsSection::Agents,
                            cx,
                        )
                    })),
                    on_plugins: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(crate::settings_view::SettingsSection::Plugins,cx)
                    })),
                    on_cloud_locations: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(
                            crate::settings_view::SettingsSection::CloudLocations,
                            cx,
                        )
                    })),
                    on_connections: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(
                            crate::settings_view::SettingsSection::Connections,
                            cx,
                        )
                    })),
                    on_developer: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_settings_section(
                            crate::settings_view::SettingsSection::Developer,
                            cx,
                        )
                    })),
                    on_language_menu_toggle: Box::new(cx.surface_listener(
                        |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                shell.toggle_settings_language_menu(cx);
                            }
                        },
                    )),
                    on_theme_menu_toggle: Box::new(cx.surface_listener(
                        |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                shell.toggle_settings_menu(
                                    crate::settings_view::SettingsMenu::Theme,
                                    cx,
                                );
                            }
                        },
                    )),
                    on_font_size_menu_toggle: Box::new(cx.surface_listener(
                        |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                shell.toggle_settings_menu(
                                    crate::settings_view::SettingsMenu::EditorFontSize,
                                    cx,
                                );
                            }
                        },
                    )),
                    on_line_height_menu_toggle: Box::new(cx.surface_listener(
                        |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                shell.toggle_settings_menu(
                                    crate::settings_view::SettingsMenu::EditorLineHeight,
                                    cx,
                                );
                            }
                        },
                    )),
                    on_menu_dismiss: Box::new(cx.surface_listener(
                        |shell, _event, _window, cx| {
                            shell.dismiss_settings_menu(cx)
                        },
                    )),
                    on_language_en: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_preferences_language(backend_protocol::LanguagePreference::En, cx)
                    })),
                    on_language_ja: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.set_preferences_language(backend_protocol::LanguagePreference::Ja, cx)
                    })),
                    on_show_hidden_entries: Box::new(cx.surface_listener(
                        |shell, _event, _window, cx| shell.toggle_show_hidden_entries(cx),
                    )),
                    on_nest_delegations: Box::new(cx.surface_listener(
                        |shell, _event, _window, cx| shell.toggle_nest_delegations(cx),
                    )),
                    on_session_icons: Box::new(cx.surface_listener(|shell, _, _, cx| {
                        let value=serde_json::Value::Bool(crate::session_icons::toggle(&shell.draft_ui_state));
                        shell.draft_ui_state.insert(crate::session_icons::STORAGE_KEY.into(),value.clone());
                        shell.api.set_ui_value(crate::session_icons::STORAGE_KEY.into(),Some(value));cx.notify();
                    })),
                    on_inbox_results: Box::new(cx.surface_listener(
                        |shell, _event, _window, cx| shell.toggle_inbox_results(cx),
                    )),
                    on_system: Box::new(cx.surface_listener(|shell, _event, window, cx| {
                        shell.set_theme(ui_core::ThemeMode::System, window, cx)
                    })),
                    on_light: Box::new(cx.surface_listener(|shell, _event, window, cx| {
                        shell.set_theme(ui_core::ThemeMode::Light, window, cx)
                    })),
                    on_dark: Box::new(cx.surface_listener(|shell, _event, window, cx| {
                        shell.set_theme(ui_core::ThemeMode::Dark, window, cx)
                    })),
                    on_font_size: Rc::new(move |font_size, _event, _window, cx| {
                        let _ = font_size_shell.update(cx, |shell, cx| {
                            shell.set_editor_font_size(font_size, cx)
                        });
                    }),
                    on_line_height: Rc::new(move |line_height, _event, _window, cx| {
                        let _ = line_height_shell.update(cx, |shell, cx| {
                            shell.set_editor_line_height(line_height, cx)
                        });
                    }),
                    on_notifications_enabled: Box::new(cx.surface_listener(
                        |shell, _event, _window, cx| shell.toggle_notifications_enabled(cx),
                    )),
                    on_task_complete: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.toggle_notifications_on_task_complete(cx)
                    })),
                    on_input_needed: Box::new(cx.surface_listener(|shell, _event, _window, cx| {
                        shell.toggle_notifications_on_input_needed(cx)
                    })),
                    },
                    crate::settings_view::SettingsPanels {
                        mobile: self.mobile_panel_content(cx),
                        measurement,
                        dictation: self.dictation_settings(cx),
                        agents: self.agents_settings_content(cx),
                        background: self.background_settings_content(cx),
                        cloud_locations: self.cloud_locations_page(cx),
                        connections: self.connections_page(cx),
                        plugins: self.plugins_page(cx),
                        plugin_dialog: self.plugin_dialog(cx),
                        local_runtime: self.local_runtime_content(cx),
                        appearance_error: self.appearance_error_content(cx),
                        diagnostics: self.runtime_diagnostics_content(cx),
                        feature_flags: self.feature_flags_content(cx),
                        developer_flags: self.developer_flags_content(cx),
                        merge: self.merge_settings_content(cx),
                        mcp: self.mcp_settings_content(cx),
                        onboarding: self.onboarding_developer_panel(cx),
                        pi_credentials: self.pi_credentials_content(cx),
                        worktrees: self.worktree_diagnostics_content(cx),
                    },
                )
            }
            Some(TabKind::File { path, task_run_id }) => {
                let tab_id = tab.expect("file tab must be present").id;
                div()
                    .size_full()
                    .font(p::workspace_font())
                    .document_child(self.file_content(tab_id, path, *task_run_id, cx))
                    .into_any_element()
            }
            Some(TabKind::Diff { run_id }) => {
                self.review_diff_panel(backend_protocol::GitScope::Run(*run_id), cx)
            }
            Some(TabKind::ProjectDiff { project_id }) => {
                self.review_diff_panel(backend_protocol::GitScope::Project(*project_id), cx)
            }
            Some(TabKind::Browser { .. }) => {
                self.browser_content(tab.expect("browser tab must be present").id, cx)
            }
            Some(TabKind::Terminal { terminal_id, .. }) => self
                .terminal_sessions
                .get(terminal_id)
                .cloned()
                .map(IntoElement::into_any_element)
                .unwrap_or_else(|| {
                    self.resource_empty_state(
                        self.ui_label("Terminal unavailable", "ターミナルを使えません"),
                        self.ui_label("The terminal session could not be restored", "ターミナルのセッションを復元できませんでした"),
                        self.ui_label("Close this tab and open a new terminal from Home or the command palette.", "このタブを閉じて、ホームまたはコマンドパレットから新しいターミナルを開いてください。"),
                    )
                }),
            Some(TabKind::Skills) => self.skills_panel_content(cx),
            Some(TabKind::Automations) => self.automations_panel(cx),
            Some(TabKind::Gallery { task_run_id }) => self.gallery_content(*task_run_id, cx),
            Some(TabKind::Recovery { original_type, .. }) => self.resource_empty_state(
                self.ui_label("Unavailable tab", "表示できないタブ"),
                original_type,
                self.ui_label("The saved tab type is unknown to this build. It remains open so it can be recovered or closed.", "このバージョンでは、保存したタブの種類を認識できません。後で復元または閉じられるよう、タブは開いたままにしています。"),
            ),
            None => {
                let detail = if self.locale() == Locale::Ja {
                    format!("＋ボタンまたは {} で新しいセッションを開けます。", secondary_shortcut("N"))
                } else {
                    format!("Open a new session with the plus button or {}.", secondary_shortcut("N"))
                };
                self.resource_empty_state(self.ui_label("Empty pane", "空のペイン"), self.ui_label("No tab is open", "開いているタブはありません"), &detail)
            }
        }
    }

    pub(super) fn overview_content(&self, tab: &Tab, cx: &mut Context<Self>) -> AnyElement {
        const RECENT_LIMIT: usize = 8;
        let active_project_id = self
            .workspace
            .active_project()
            .and_then(|project| project.server_project_id);
        let active_project = active_project_id.and_then(|project_id| {
            self.sessions
                .read(cx)
                .backend_projects()
                .iter()
                .find(|project| project.id == project_id)
        });
        let is_general = active_project.is_some_and(|project| project.is_general);
        let project_name = if is_general {
            self.text(T::ChatsSection).to_string()
        } else {
            active_project
                .map(|project| project.name.clone())
                .or_else(|| {
                    self.workspace.active_project().and_then(|project| {
                        project
                            .root
                            .file_name()
                            .and_then(|name| name.to_str())
                            .map(str::to_string)
                    })
                })
                .unwrap_or_else(|| self.text(T::SettingsTabsWorkspace).into())
        };
        let mut recent_sessions = self
            .sessions
            .read(cx)
            .display_tasks()
            .tasks
            .iter()
            .filter(|task| {
                active_project_id == Some(task.project_id)
                    && !matches!(task.status, TaskStatus::Cancelled)
            })
            .cloned()
            .collect::<Vec<_>>();
        recent_sessions.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        recent_sessions.truncate(RECENT_LIMIT);
        let has_recent_sessions = !recent_sessions.is_empty();

        let recent_rows = recent_sessions
            .into_iter()
            .map(|task| {
                let task_id = task.id;
                let title = if task.title.trim().is_empty() {
                    self.text(T::HomeUntitledSession).to_string()
                } else {
                    task.title.clone()
                };
                let open_title = title.clone();
                let relative = ui_core::i18n::format_relative_time(
                    self.locale(),
                    self.utc_now().timestamp_millis(),
                    task.updated_at.timestamp_millis(),
                    if self.locale() == Locale::Ja {
                        ui_core::i18n::RelativeTimeStyle::Long
                    } else {
                        ui_core::i18n::RelativeTimeStyle::Compact
                    },
                );
                let leading = agent_logo(task.last_executor.as_deref(), 16.0, p::muted())
                    .unwrap_or_else(|| div().w(px(16.0)).flex_none().into_any_element());
                self.laid_out_for(
                    vec![format!("session.open:{task_id}")],
                    div()
                        .id(SharedString::from(format!("overview-recent-{task_id}")))
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(gpui::rgba(0x00000000))
                        .cursor_pointer()
                        .hover(|style| style.border_color(p::card_border()).bg(p::canvas()))
                        .on_hover(
                            cx.surface_listener(move |shell, hovered: &bool, _window, cx| {
                                shell.sidebar_preview_row_hover(task_id, *hovered, cx)
                            }),
                        )
                        .on_click(cx.surface_listener(
                            move |shell, event: &ClickEvent, _window, cx| {
                                if event.standard_click() {
                                    shell.dismiss_sidebar_preview();
                                    shell.open_session(task_id, open_title.clone(), cx);
                                }
                            },
                        ))
                        .document_child(leading)
                        .document_child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .when(task.title.trim().is_empty(), |label| label.opacity(0.6))
                                .document_child(title),
                        )
                        .document_child(
                            div()
                                .flex_none()
                                .text_size(px(10.0))
                                .text_color(p::muted())
                                .opacity(0.65)
                                .document_child(relative),
                        )
                        .into_any_element(),
                )
            })
            .collect::<Vec<_>>();

        let launcher = div()
            .id("overview-scroll")
            .overflow_x_scroll()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .items_center()
            .justify_center()
            .document_child(
                div()
                    .w(px(288.0))
                    .flex_none()
                    .py(px(40.0))
                    .flex()
                    .flex_col()
                    .gap(px(24.0))
                    // Launcher body size for every row label that does not set its
                    // own; without it the rows fall back to the framework default
                    // and read a size larger than the rest of the shell.
                    .text_size(px(14.0))
                    .line_height(px(20.0))
                    .document_child(
                        self.laid_out_for(
                            vec!["overview.project-switcher".into()],
                            div()
                                .relative()
                                .id("overview-project-switcher-trigger")
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .mx(px(-4.0))
                                .px(px(4.0))
                                .py(px(2.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .hover(|style| style.bg(p::hover()))
                                .on_click(cx.surface_listener(
                                    |shell, event: &ClickEvent, window, cx| {
                                        if event.standard_click() {
                                            cx.stop_propagation();
                                            shell.toggle_overview_project_switcher(window, cx);
                                        }
                                    },
                                ))
                                .document_child(icon("folder", 16.0, p::muted()))
                                .document_child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .text_size(px(16.0))
                                        .line_height(px(24.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .document_child(project_name),
                                )
                                .document_child(icon("chevron-down", 14.0, p::muted()))
                                .when(self.overview_project_switcher_open, |header| {
                                    header
                                        .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                                            cx.stop_propagation()
                                        })
                                })
                                .children(
                                    self.surfaces
                                        .render(
                                            "overview-project-switcher",
                                            self.overview_project_switcher_open.then_some(()),
                                            POPUP_DURATION,
                                            |()| self.overview_project_switcher_popover(cx),
                                        )
                                        .map(deferred),
                                ),
                        ),
                    )
                    .document_child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .document_child(
                                div()
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .text_color(p::muted())
                                    .document_child(self.text(T::HomeOpen)),
                            )
                            .document_child(
                                self.laid_out_for(
                                    vec!["overview.new-session".into()],
                                    div()
                                        .id("overview-new-session")
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(gpui::rgba(0x00000000))
                                        .cursor_pointer()
                                        .hover(|style| {
                                            style.border_color(p::card_border()).bg(p::canvas())
                                        })
                                        .on_click(cx.surface_listener(
                                            |shell, _event, _window, cx| {
                                                shell.open_new_session_tab(cx)
                                            },
                                        ))
                                        .document_child(icon("plus", 16.0, p::muted()))
                                        .document_child(
                                            div().flex_1().document_child(self.text(T::NewSession)),
                                        ),
                                ),
                            )
                            .document_child(
                                self.laid_out_for(
                                    vec!["overview.search-files".into()],
                                    div()
                                        .id("overview-search-files")
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(gpui::rgba(0x00000000))
                                        .cursor_pointer()
                                        .hover(|style| {
                                            style.border_color(p::card_border()).bg(p::canvas())
                                        })
                                        .on_click(cx.surface_listener(
                                            |shell, _event, window, cx| {
                                                shell.select_right_panel(
                                                    RightDockPanel::Search,
                                                    window,
                                                    cx,
                                                )
                                            },
                                        ))
                                        .document_child(icon("search", 16.0, p::muted()))
                                        .document_child(
                                            div()
                                                .flex_1()
                                                .document_child(self.text(T::HomeSearchFiles)),
                                        )
                                        .document_child(
                                            div()
                                                .rounded(px(4.0))
                                                .bg(p::hover())
                                                .px(px(6.0))
                                                .py(px(2.0))
                                                .text_size(px(10.0))
                                                .text_color(p::muted())
                                                .document_child(secondary_shortcut("K")),
                                        ),
                                ),
                            )
                            .document_child(
                                self.laid_out_for(
                                    vec!["overview.skills".into()],
                                    div()
                                        .id("overview-skills")
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(gpui::rgba(0x00000000))
                                        .cursor_pointer()
                                        .hover(|style| {
                                            style.border_color(p::card_border()).bg(p::canvas())
                                        })
                                        .on_click(cx.surface_listener(
                                            |shell, _event, _window, cx| shell.open_skills(cx),
                                        ))
                                        .document_child(icon("book-open", 16.0, p::muted()))
                                        .document_child(
                                            div().flex_1().document_child(self.text(T::HomeSkills)),
                                        ),
                                ),
                            )
                            .document_child(
                                self.laid_out_for(
                                    vec!["overview.gallery".into()],
                                    div()
                                        .id("overview-gallery")
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(gpui::rgba(0x00000000))
                                        .cursor_pointer()
                                        .hover(|style| {
                                            style.border_color(p::card_border()).bg(p::canvas())
                                        })
                                        .on_click(cx.surface_listener(
                                            |shell, _event, _window, cx| shell.open_gallery(cx),
                                        ))
                                        .document_child(icon("image", 16.0, p::muted()))
                                        .document_child(
                                            div()
                                                .flex_1()
                                                .document_child(self.text(T::WorktreeGalleryTab)),
                                        ),
                                ),
                            ),
                    )
                    .when(has_recent_sessions, |column| {
                        column.document_child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .document_child(
                                    div()
                                        .text_size(px(12.0))
                                        .line_height(px(16.0))
                                        .text_color(p::muted())
                                        .document_child(self.text(T::HomeRecent)),
                                )
                                .document_child(
                                    div().flex().flex_col().gap(px(4.0)).children(recent_rows),
                                ),
                        )
                    }),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .document_child(self.session_header(tab, cx))
            .document_child(launcher)
            .document_child(self.region(
                regions::Region::Composer(tab.id),
                gpui::StyleRefinement::default().w_full().flex_none(),
                cx,
            ))
            .into_any_element()
    }

    pub(super) fn overview_project_switcher_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let targets = self.overview_project_targets(cx);
        let active_project_id = self
            .workspace
            .active_project()
            .and_then(|project| project.server_project_id);
        let rows = targets
            .iter()
            .enumerate()
            .filter_map(|(index, project_id)| {
                let project = self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id == *project_id)?;
                let selected = self.overview_project_switcher_active_index == index;
                let active = active_project_id == Some(*project_id);
                let project_id = *project_id;
                let (glyph, label) =
                    super::conversation::project_choice_label(project, self.locale());
                let path = (!project.is_general && !project.git_repo_path.is_empty())
                    .then(|| project.git_repo_path.clone());
                Some(
                    self.laid_out_for(
                        vec![format!("overview.project:{project_id}")],
                        div()
                            .id(SharedString::from(format!("overview-project-{project_id}")))
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .when(selected, |row| row.bg(p::hover()))
                            .hover(|style| style.bg(p::hover()))
                            .on_hover(cx.surface_listener(
                                move |shell, hovered: &bool, _window, cx| {
                                    if *hovered
                                        && shell.overview_project_switcher_active_index != index
                                    {
                                        shell.overview_project_switcher_active_index = index;
                                        cx.notify();
                                    }
                                },
                            ))
                            .on_click(cx.surface_listener(
                                move |shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        shell.overview_project_switcher_open = false;
                                        shell.open_project(project_id, cx);
                                    }
                                },
                            ))
                            .document_child(icon(glyph, 14.0, p::muted()))
                            .document_child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .document_child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .when(active, |label| {
                                                label.font_weight(gpui::FontWeight::MEDIUM)
                                            })
                                            .document_child(label),
                                    )
                                    .when_some(path, |column, path| {
                                        column.document_child(
                                            div()
                                                .truncate()
                                                .text_size(px(10.0))
                                                .text_color(p::muted())
                                                .document_child(path),
                                        )
                                    }),
                            )
                            .when(active, |row| {
                                row.document_child(icon("check", 13.0, p::muted()))
                            })
                            .into_any_element(),
                    ),
                )
            });

        div()
            .id("overview-project-switcher")
            .absolute()
            .left(px(0.0))
            .top(px(28.0))
            .w(px(256.0))
            .max_h(px(320.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(12.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow_md()
            // Keeps rows behind the popover from lighting up on hover.
            .occlude()
            .on_click(|_event, _window, cx| cx.stop_propagation())
            // Presses and wheel events inside the popover must not dismiss it; the inner
            // result list still scrolls because it handles the event first.
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation()
            })
            .on_scroll(|_event, _window, cx| cx.stop_propagation())
            .document_child(
                search_header(&self.overview_project_search_input, cx)
                    .rounded_t(px(11.0))
                    .h(px(36.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .px(px(10.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .document_child(icon("search", 14.0, p::muted()))
                    .document_child(AnyView::from(self.overview_project_search_input.clone())),
            )
            .document_child(
                div()
                    .id("overview-project-switcher-results")
                    .min_h_0()
                    .max_h(px(256.0))
                    .overflow_y_scroll()
                    .p(px(4.0))
                    .when(targets.is_empty(), |list| {
                        list.document_child(
                            div()
                                .px(px(8.0))
                                .py(px(10.0))
                                .text_size(px(12.0))
                                .text_color(p::muted())
                                .document_child(if self.session_ui.open_project_tabs.is_empty() {
                                    self.text(T::HomeNoOpenProjects)
                                } else {
                                    self.text(T::HomeNoMatches)
                                }),
                        )
                    })
                    .children(rows),
            )
            .popup_motion(PopupSide::Bottom)
    }
}

/// The line under a session row's title.
fn sidebar_row_subline(text: String) -> gpui::Div {
    div()
        .ellipsize()
        .text_size(px(12.0))
        .line_height(px(16.0))
        .text_color(p::quiet_text())
        .document_child(text)
}

/// The line under a related session's title: the session it continues
/// (the purple fork, its text purple too) or was delegated by (the blue
/// paper plane), behind the relation's mark.
fn sidebar_row_relation(
    glyph: &'static str,
    mark: gpui::Rgba,
    text_color: gpui::Rgba,
    text: String,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .min_w_0()
        .document_child(icon(glyph, 11.0, mark).flex_none())
        .document_child(sidebar_row_subline(text).min_w_0().text_color(text_color))
}

/// A muted icon and label beside a session row's title: the host it runs on,
/// its branch. The title gives way first; the label keeps its own width up to
/// a cap, then ellipsizes.
pub(super) fn sidebar_row_meta(glyph: &'static str, label: String) -> AnyElement {
    div()
        .flex()
        .flex_shrink_0()
        .max_w(px(96.0))
        .items_center()
        .gap(px(3.0))
        .text_size(px(11.5))
        .line_height(px(16.0))
        .text_color(p::quiet_text())
        .document_child(icon(glyph, 11.0, p::quiet_text()))
        .document_child(div().min_w_0().ellipsize().document_child(label))
        .into_any_element()
}

/// A 24px control on a band heading. `accent` tints it while the setting it
/// opens is narrowing the list.
fn sidebar_header_action(
    id: &'static str,
    glyph: &'static str,
    accent: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    tooltip: impl Into<SharedString>,
    cx: &Context<ChroShell>,
) -> AnyElement {
    let group = SharedString::from(format!("{id}-group"));
    div()
        .id(id)
        .debug_selector(|| id.into())
        .group(group.clone())
        .flex_none()
        .size(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(|style| style.bg(p::row_action_hover()))
        .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .child(
            icon(glyph, 15.0, if accent { p::blue() } else { p::icon_fg() })
                .when(!accent, |glyph| {
                    glyph.group_hover(group, |style| style.text_color(p::text()))
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod project_badge_tests {
    use super::{project_badge_color, tooltip_label_lines};

    #[test]
    fn multiline_tooltips_shape_each_metadata_line_separately() {
        let lines = tooltip_label_lines("file.md\n12 B\nModified yesterday\nCreated yesterday");
        assert_eq!(lines.len(), 4);
        assert!(lines.iter().all(|line| !line.contains(['\n', '\r'])));
        assert_eq!(lines[1].as_ref(), "12 B");
    }

    #[test]
    fn preset_and_custom_badge_colors_resolve_but_invalid_values_do_not() {
        assert!(project_badge_color("purple").is_some());
        assert!(project_badge_color("#8a6ad2").is_some());
        assert!(project_badge_color("not-a-color").is_none());
    }
}
