//! Task-scoped browser journal. Replacements use the run-local display key,
//! even if loading older turns changes every position in the strip.
use super::*;
use backend_protocol::{DisplayEntry, NormalizedEntryType};
mod privacy;
mod step;
#[cfg(test)]
mod tests;
pub(in crate::shell) use privacy::CapturePrivacy;
use privacy::Guard;
pub(super) use step::is_browser;
use step::Step;

#[derive(Default)]
pub(super) struct Journal {
    steps: Arc<Vec<Step>>,
    selected: Option<String>,
    guard: Guard,
    resumed: Option<String>,
}

impl Journal {
    pub(super) fn update(&mut self, entries: &mut Arc<Vec<DisplayEntry>>, before: &[DisplayEntry]) {
        // A manual interval never enters the image loader, searchable tool
        // output or journal, including replacements and subsequent replays.
        self.guard.filter(entries, before);
        if self.guard.paused && !self.steps.is_empty() {
            return;
        }
        let mut steps: Vec<Step> = Vec::new();
        let mut count = 0;
        for entry in entries.iter() {
            if matches!(
                entry.normalized().map(|e| &e.entry_type),
                Some(NormalizedEntryType::UserMessage)
            ) {
                count = 0;
            }
            let Some(mut step) = Step::parse(entry) else {
                continue;
            };
            if step.manual {
                self.guard.pause(&steps);
                self.guard.excluded.insert(entry.key.clone());
                break;
            }
            if let Some(previous) = steps.last_mut().filter(|_| count > 0) {
                previous.last = false;
                if step.url.is_empty() {
                    step.url.clone_from(&previous.url)
                }
                if step.title.is_empty() && step.url == previous.url {
                    step.title.clone_from(&previous.title)
                }
                if step.profile.is_empty() {
                    step.profile.clone_from(&previous.profile)
                }
                step.port = step.port.or(previous.port);
            }
            count += 1;
            step.count = count;
            step.last = true;
            steps.push(step);
        }
        if self.guard.paused {
            let safe: HashSet<_> = steps.iter().map(|s| &s.key).collect();
            Arc::make_mut(entries).retain(|e| {
                if !is_browser(e) || safe.contains(&e.key) {
                    return true;
                }
                self.guard.excluded.insert(e.key.clone());
                false
            });
        }
        self.steps = Arc::new(steps);
    }

    pub(super) fn release(&mut self) {
        self.steps = Arc::default();
    }
}

impl Journal {
    // Commands such as "get title" do not take a new screenshot. Keep
    // the most recent frame of this turn, with its own overlay and number.
    fn card_frame(&self, index: usize) -> &Step {
        let step = &self.steps[index];
        self.steps[..=index]
            .iter()
            .rev()
            .take(step.count)
            .find(|s| s.image.is_some())
            .unwrap_or(step)
    }

    fn position(&self) -> Option<usize> {
        match self.selected.as_ref() {
            Some(key) => self.steps.iter().position(|s| s.key == *key),
            None => self.steps.len().checked_sub(1),
        }
    }
    fn select(&mut self, key: Option<String>) {
        if !self.guard.paused {
            self.selected = key.filter(|k| self.steps.last().is_none_or(|s| s.key != *k));
        }
    }
}

impl Step {
    fn description(&self) -> String {
        format!("{}  {}", self.action, self.target)
            .trim()
            .to_owned()
    }
    fn identity(&self) -> String {
        let profile = self.profile.rsplit('/').next().unwrap_or_default();
        self.port
            .map_or_else(|| profile.into(), |port| format!("{profile} :{port}"))
    }
}

fn button(label: &'static str, glyph: &'static str) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(9.))
        .h(px(26.))
        .rounded(px(7.))
        .bg(p::hover())
        .text_size(px(11.5))
        .text_color(p::text())
        .cursor_pointer()
        .hover(|s| s.bg(p::pressed()))
        .child(icon(glyph, 13., p::muted()))
        .child(label)
}

fn login_prompt(prompt: &ApprovalPrompt) -> bool {
    use step::login;
    match prompt {
        ApprovalPrompt::Questions { questions, .. } => questions
            .iter()
            .any(|q| login(&q.header) || login(&q.question)),
        ApprovalPrompt::Mcp { prompt, .. } => {
            login(&prompt.message) || prompt.title.as_deref().is_some_and(login)
        }
        ApprovalPrompt::Guarded { request, .. } => match request {
            GuardedRequest::Command {
                command,
                description,
            } => login(command) || description.as_deref().is_some_and(login),
            GuardedRequest::Tool { name, details } => login(name) || login(details),
        },
    }
}

impl ChroShell {
    pub(in crate::shell) fn open_captures(&mut self, cx: &mut Context<Self>) {
        self.capture_panel_open = true;
        self.right_panel_focused_index = 3;
        self.pane_maximized = false;
        let dock = &mut self.workspace.chrome.right_dock;
        dock.active_panel.get_or_insert(RightDockPanel::FileTree);
        dock.collapsed = false;
        cx.notify()
    }

    fn select_capture(&mut self, task: TaskId, key: Option<String>, cx: &mut Context<Self>) {
        self.conversation_model.update(cx, |model, _| {
            if let Some(j) = model.journals.get_mut(&task) {
                j.select(key)
            }
        });
        cx.notify()
    }

    fn private_capture(&self) -> Div {
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(9.))
            .items_center()
            .justify_center()
            .bg(p::hover())
            .text_size(px(12.))
            .text_color(p::muted())
            .child(icon("eye-off", 20., p::muted()))
            .child(self.text(T::CaptureOff))
    }

    // Resolve files only after the privacy check, through the same backend
    // as conversation attachments (including remote workspaces).
    fn viewport(&self, tab: TabId, step: &Step, small: bool, cx: &App) -> Div {
        let frame = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(p::hover());
        let source = step.image.as_ref().and_then(|src| {
            if src.starts_with("data:image/") {
                return Some(src.clone());
            }
            match self.resolved_local_image(tab, src, true, ShellHost::now(cx), cx) {
                ResolvedLocalImage::Found { url, .. } => Some(url),
                _ => None,
            }
        });
        let Some(source) = source else {
            return frame
                .flex()
                .items_center()
                .justify_center()
                .gap(px(5.))
                .text_size(px(11.))
                .text_color(p::muted())
                .child(icon("image", 14., p::muted()))
                .when(!small, |d| d.child(self.text(T::CaptureMissing)));
        };
        let image = conversation_image(source)
            .size_full()
            .object_fit(ObjectFit::Contain);
        let [w, h] = step.viewport.unwrap_or([1280., 800.]);
        let cursor = step.cursor;
        let target = step.bounds;
        frame.child(image).when(!small, |frame| {
            frame.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let scale = (f32::from(bounds.size.width) / w)
                            .min(f32::from(bounds.size.height) / h);
                        let at = |x: f32, y: f32| {
                            point(
                                bounds.center().x + px((x - w / 2.) * scale),
                                bounds.center().y + px((y - h / 2.) * scale),
                            )
                        };
                        if let Some([x, y, width, height]) = target {
                            for (stroke, color) in [(8., p::primary_alpha(0.15)), (1.5, p::blue())]
                            {
                                let mut path = gpui::PathBuilder::stroke(px(stroke));
                                path.move_to(at(x, y));
                                for pt in [
                                    at(x + width, y),
                                    at(x + width, y + height),
                                    at(x, y + height),
                                    at(x, y),
                                ] {
                                    path.line_to(pt)
                                }
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, color)
                                }
                            }
                        }
                        if let Some([x, y]) = cursor {
                            let origin = at(x, y);
                            let mut path = gpui::PathBuilder::fill();
                            path.move_to(origin);
                            for (dx, dy) in [(4., 16.), (7., 10.), (14., 9.), (0., 0.)] {
                                path.line_to(origin + point(px(dx), px(dy)))
                            }
                            if let Ok(path) = path.build() {
                                window.paint_path(path, p::blue())
                            }
                        }
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
        })
    }

    pub(super) fn capture_card(
        &self,
        tab: TabId,
        entries: &[DisplayEntry],
        live: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let task = self.task_id_for_tab(tab)?;
        let journal = self.conversation_model.read(cx).journals.get(&task)?;
        let entry = entries.iter().rev().find(|e| is_browser(e))?;
        let index = journal
            .steps
            .iter()
            .rposition(|s| s.key == entry.key && s.last)?;
        let steps = journal.steps.clone();
        let step = &steps[index];
        let paused = journal.guard.paused;
        let mut card = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(14.))
            .p(px(10.))
            .border_1()
            .border_color(p::card_border())
            .rounded(px(8.))
            .bg(p::card_bg())
            .overflow_hidden()
            .h(px(if live { 178. } else { 126. }));
        let label = if paused {
            self.text(T::CaptureOff).to_string()
        } else if step.waiting && live && journal.resumed.as_ref() != Some(&step.key) {
            self.text(T::CaptureHandoff).into()
        } else if live {
            self.text_with(T::CaptureStep, &[("count", &step.count.to_string())])
        } else if step.count == 1 {
            self.text(T::CaptureOne).into()
        } else {
            self.text_with(T::CaptureCount, &[("count", &step.count.to_string())])
        };
        if paused {
            card = card.child(self.private_capture())
        } else {
            let frame = journal.card_frame(index);
            let profile = step.identity();
            let key = frame.key.clone();
            let open = button(self.text(T::CaptureOpen), "panel-right")
                .id(SharedString::from(format!("capture-{}", step.key)))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    cx.stop_propagation();
                    shell.select_capture(task, Some(key.clone()), cx);
                    shell.open_captures(cx);
                }));
            card = card
                .child(
                    div()
                        .w(relative(if live { 0.43 } else { 0.33 }))
                        .h_full()
                        .flex_none()
                        .rounded(px(5.))
                        .overflow_hidden()
                        .relative()
                        .child(self.viewport(tab, frame, false, cx))
                        .when(frame.key != step.key, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top(px(4.))
                                    .left(px(4.))
                                    .px(px(5.))
                                    .rounded(px(4.))
                                    .bg(p::card_bg())
                                    .text_color(p::muted())
                                    .text_size(px(10.))
                                    .child(self.text_with(
                                        T::CaptureStep,
                                        &[("count", &frame.count.to_string())],
                                    )),
                            )
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(if live { 7. } else { 3. }))
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(p::muted())
                        .child(
                            div()
                                .flex()
                                .gap(px(7.))
                                .items_center()
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(13.))
                                        .text_color(p::text())
                                        .child(if step.title.is_empty() {
                                            self.text(T::CaptureBrowser).to_string()
                                        } else {
                                            step.title.clone()
                                        }),
                                )
                                .when(!profile.is_empty(), |d| {
                                    d.child(icon("server", 11., p::muted())).child(
                                        div()
                                            .max_w(relative(0.48))
                                            .truncate()
                                            .text_size(px(11.))
                                            .child(profile),
                                    )
                                }),
                        )
                        .child(div().truncate().child(step.url.clone()))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .items_center()
                                .child(icon(
                                    if live { "circle-filled" } else { "check" },
                                    9.,
                                    if live { p::blue() } else { p::muted() },
                                ))
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(p::text())
                                        .child(step.description()),
                                ),
                        )
                        .when(live, |d| {
                            d.children(
                                steps[..index]
                                    .iter()
                                    .rev()
                                    .take((step.count - 1).min(2))
                                    .map(|s| {
                                        div().truncate().text_size(px(11.5)).child(s.description())
                                    }),
                            )
                        })
                        .child(div().flex().child(open)),
                )
        }
        Some(
            div()
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(px(28.))
                        .text_size(px(13.))
                        .text_color(p::muted())
                        .child(icon("monitor", 14., p::muted()))
                        .child(self.text(T::CaptureBrowser))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(if paused { p::amber() } else { p::quiet_text() })
                                .child(label),
                        ),
                )
                .child(card)
                .into_any_element(),
        )
    }

    pub(super) fn capture_handoff(&self, tab: TabId, cx: &mut Context<Self>) -> Option<AnyElement> {
        let task = self.task_id_for_tab(tab)?;
        let j = self.conversation_model.read(cx).journals.get(&task)?;
        let paused = j.guard.paused;
        let last = j.steps.last();
        let prompt = self
            .approvals_for_tab(tab, cx)
            .into_iter()
            .find(login_prompt);
        let request = prompt
            .as_ref()
            .map(|p| p.approval_id().to_owned())
            .or_else(|| {
                last.filter(|s| s.waiting && self.session_turn_running(tab, task, cx))
                    .map(|s| s.key.clone())
            });
        if !paused && (request.is_none() || j.resumed == request) {
            return None;
        }
        let (title, body, action) = if paused {
            (T::CaptureManual, T::CapturePrivacy, T::CaptureResume)
        } else {
            (T::CaptureHandoff, T::CaptureGuide, T::CaptureStart)
        };
        let toggle = button(self.text(action), if paused { "play" } else { "pause" })
            .id(SharedString::from(format!("handoff-{tab}")))
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.conversation_model.update(cx, |model, _| {
                    if let Some(j) = model.journals.get_mut(&task) {
                        if paused {
                            j.guard.resume();
                        } else {
                            j.guard.pause(&j.steps);
                            j.resumed = request.clone();
                        }
                    }
                });
                shell.publish_capture_privacy(task, cx);
                cx.notify()
            }));
        Some(
            div()
                .mb(px(8.))
                .bg(p::card_bg())
                .rounded(px(12.))
                .border_1()
                .border_color(p::card_border())
                .shadow_sm()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(icon(
                            if paused { "eye-off" } else { "clock" },
                            14.,
                            p::amber(),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(self.text(title)),
                        )
                        .child(toggle),
                )
                .child(
                    div()
                        .bg(p::hover())
                        .p(px(8.))
                        .rounded(px(7.))
                        .text_size(px(12.))
                        .text_color(p::muted())
                        .child(self.text(body)),
                )
                .into_any_element(),
        )
    }

    pub(in crate::shell) fn capture_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let empty = || {
            div()
                .p(px(16.))
                .text_size(px(12.))
                .text_color(p::muted())
                .child(self.text(T::CaptureEmpty))
                .into_any_element()
        };
        let Some(tab) = self.active_surface_tab().map(|t| t.id) else {
            return empty();
        };
        let Some(task) = self.task_id_for_tab(tab) else {
            return empty();
        };
        let Some(j) = self.conversation_model.read(cx).journals.get(&task) else {
            return empty();
        };
        if j.guard.paused {
            return self.private_capture().into_any_element();
        }
        let Some(index) = j.position() else {
            return div()
                .child(empty())
                .child(
                    button(self.text(T::CaptureLatest), "arrow-up")
                        .id("follow-again")
                        .on_click(
                            cx.listener(move |shell, _, _, cx| {
                                shell.select_capture(task, None, cx)
                            }),
                        ),
                )
                .into_any_element();
        };
        let steps = j.steps.clone();
        let step = &steps[index];
        let past = j.selected.is_some();
        let width = self.workspace.chrome.right_dock.width;
        let visible = ((width - 18.) / 80.).floor().max(1.) as usize;
        let start = index
            .saturating_sub(visible / 2)
            .min(steps.len().saturating_sub(visible));
        let mut strip = div().flex().gap(px(6.)).mx(px(12.)).flex_none().h(px(52.));
        let mut list = div()
            .id(SharedString::from(format!("capture-list-{task}")))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(8.));
        for (i, item) in steps.iter().enumerate().rev() {
            let key = item.key.clone();
            let click =
                move |shell: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                    shell.select_capture(task, Some(key.clone()), cx)
                };
            let selected = i == index;
            if (start..start + visible).contains(&i) {
                strip = strip.child(
                    div()
                        .id(("capture-frame", i))
                        .cursor_pointer()
                        .flex_none()
                        .w(px(74.))
                        .h(px(52.))
                        .border_2()
                        .rounded(px(6.))
                        .border_color(if selected {
                            p::blue()
                        } else {
                            p::card_border()
                        })
                        .overflow_hidden()
                        .child(self.viewport(tab, item, true, cx))
                        .on_click(cx.listener(click.clone())),
                )
            }
            list = list.child(
                div()
                    .id(("capture-action", i))
                    .cursor_pointer()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .px(px(9.))
                    .flex_none()
                    .h(px(34.))
                    .when(selected, |r| r.bg(p::primary_alpha(0.1)))
                    .hover(|r| r.bg(p::hover()))
                    .on_click(cx.listener(click))
                    .child(
                        div()
                            .w(px(24.))
                            .text_color(if selected { p::blue() } else { p::muted() })
                            .child((i + 1).to_string()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .child(item.description()),
                    ),
            )
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(px(10.))
            .text_size(px(12.))
            .text_color(p::text())
            .child(
                div()
                    .h(px(40.))
                    .flex_none()
                    .bg(p::hover())
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("link", 12., p::muted()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .rounded(px(4.))
                            .px(px(7.))
                            .line_height(px(24.))
                            .bg(p::card_bg())
                            .child(step.url.clone()),
                    ),
            )
            .when(past, |panel| {
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .mx(px(12.))
                        .text_color(p::amber())
                        .child(self.text(T::CapturePast))
                        .child(
                            button(self.text(T::CaptureLatest), "arrow-up")
                                .id("capture-follow")
                                .on_click(cx.listener(move |shell, _, _, cx| {
                                    shell.select_capture(task, None, cx)
                                })),
                        ),
                )
            })
            .child(
                div()
                    .mx(px(12.))
                    .h(px((width - 24.) * 0.625))
                    .flex_none()
                    .rounded(px(6.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(p::card_border())
                    .child(self.viewport(tab, step, false, cx)),
            )
            .child(
                div()
                    .mx(px(12.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.text(T::CaptureHistory))
                    .child(format!("{} / {}", index + 1, steps.len())),
            )
            .child(strip)
            .child(list)
            .into_any_element()
    }
}
