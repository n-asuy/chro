//! Task-scoped browser journal and its two views: one card per turn in the
//! conversation and the browser preview in the right pane. Replacements use
//! the run-local display key, even if loading older turns moves every step.
use super::*;
use backend_protocol::{DisplayEntry, NormalizedEntryType};
mod card;
mod panel;
mod parts;
mod privacy;
mod step;
#[cfg(test)]
mod tests;
pub(in crate::shell) use privacy::CapturePrivacy;
use privacy::Guard;
pub(super) use step::is_browser;
use step::{Step, Verb};

#[derive(Default)]
pub(super) struct Journal {
    steps: Arc<Vec<Step>>,
    selected: Option<String>,
    guard: Guard,
    /// The sign-in request the user took over, so it is not asked again.
    resumed: Option<String>,
    /// The right pane lists every step under the preview.
    steps_open: bool,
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
            // A query on a sign-in page inherits the page, so it waits too.
            step.waiting |= step::sign_in_page(&step.url);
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

/// What the conversation shows for the steps of one turn.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Presence {
    /// The user is signing in: nothing from the screen, only the resume control.
    Manual,
    /// The agent stopped at a sign-in or verification page.
    SignIn {
        request: String,
    },
    /// A sign-in that was handled, taken over by the user or not.
    SignedIn {
        manual: bool,
    },
    Live,
    Finished,
}

/// Where a turn's screen goes in the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Preview {
    Frame,
    /// The right pane shows it; the card says so instead of repeating it.
    Side,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// One activity line: a turn without a screen.
    Line,
    Card(Preview),
    /// The manual sign-in card: heading and one note, never a screen.
    Note,
    /// A handled sign-in, one row with a badge.
    Resolved,
    /// A finished turn: one row with a 60 x 40 capture.
    Pill,
}

impl Presence {
    fn shape(&self, side: bool, image: bool) -> Shape {
        let preview = if side {
            Preview::Side
        } else if image {
            Preview::Frame
        } else {
            Preview::Hidden
        };
        match self {
            Self::Manual => Shape::Note,
            Self::SignIn { .. } => Shape::Card(preview),
            Self::SignedIn { .. } => Shape::Resolved,
            Self::Live | Self::Finished if !image => Shape::Line,
            Self::Live => Shape::Card(preview),
            Self::Finished => Shape::Pill,
        }
    }
}

impl Journal {
    // Commands such as "get title" do not take a new screenshot. Keep
    // the most recent frame of this turn, with its own overlay.
    fn card_frame(&self, index: usize) -> &Step {
        let step = &self.steps[index];
        self.steps[..=index]
            .iter()
            .rev()
            .take(step.count)
            .find(|s| s.image.is_some())
            .unwrap_or(step)
    }

    /// The steps of the turn that ends at `index`.
    fn turn(&self, index: usize) -> &[Step] {
        &self.steps[index + 1 - self.steps[index].count..=index]
    }

    /// The host the turn ended on and how many pages it visited.
    fn pages(&self, index: usize) -> (&str, usize) {
        let turn = self.turn(index);
        let pages = turn
            .iter()
            .map(Step::page)
            .filter(|page| !page.is_empty())
            .collect::<HashSet<_>>()
            .len();
        (self.steps[index].host(), pages)
    }

    /// `approval` is a pending sign-in approval of the task, if any.
    fn presence(&self, index: usize, running: bool, approval: Option<&str>) -> Presence {
        let step = &self.steps[index];
        let latest = index + 1 == self.steps.len();
        if latest && self.guard.paused {
            return Presence::Manual;
        }
        if latest && (step.waiting || approval.is_some()) {
            let request = approval.unwrap_or(&step.key);
            if self.resumed.as_deref() != Some(request) {
                return Presence::SignIn {
                    request: request.to_owned(),
                };
            }
            return Presence::SignedIn { manual: true };
        }
        if step.waiting {
            return Presence::SignedIn {
                manual: self.resumed.as_deref() == Some(step.key.as_str()),
            };
        }
        if running {
            Presence::Live
        } else {
            Presence::Finished
        }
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

    /// Take over a sign-in (`Some(request)`) or hand the browser back.
    /// Taking over stops recording before the user types anything.
    fn set_manual(&mut self, request: Option<String>) {
        match request {
            Some(request) => {
                self.guard.pause(&self.steps);
                self.resumed = Some(request);
            }
            None => self.guard.resume(),
        }
    }
}

impl Step {
    fn identity(&self) -> String {
        let profile = self.profile.rsplit('/').next().unwrap_or_default();
        self.port
            .map_or_else(|| profile.into(), |port| format!("{profile} :{port}"))
    }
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

    /// Close the browser preview along with the pane it opened.
    fn close_captures(&mut self, cx: &mut Context<Self>) {
        if self.captures_visible() {
            self.toggle_right_dock(cx);
        }
        self.capture_panel_open = false;
        cx.notify()
    }

    /// The right pane is on screen showing the browser preview.
    fn captures_visible(&self) -> bool {
        self.capture_panel_open
            && !self.pane_maximized
            && !self.workspace.chrome.right_dock.collapsed
    }

    /// The right pane currently previews this tab's browser.
    fn captures_shown_for(&self, tab: TabId) -> bool {
        self.captures_visible() && self.active_surface_tab().is_some_and(|t| t.id == tab)
    }

    fn select_capture(&mut self, task: TaskId, key: Option<String>, cx: &mut Context<Self>) {
        self.conversation_model.update(cx, |model, _| {
            if let Some(j) = model.journals.get_mut(&task) {
                j.select(key)
            }
        });
        cx.notify()
    }

    fn show_capture(&mut self, task: TaskId, key: Option<String>, cx: &mut Context<Self>) {
        self.select_capture(task, key, cx);
        self.open_captures(cx);
    }

    fn toggle_capture_steps(&mut self, task: TaskId, cx: &mut Context<Self>) {
        self.conversation_model.update(cx, |model, _| {
            if let Some(j) = model.journals.get_mut(&task) {
                j.steps_open = !j.steps_open
            }
        });
        cx.notify()
    }

    fn set_capture_manual(
        &mut self,
        task: TaskId,
        request: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.conversation_model.update(cx, |model, _| {
            if let Some(j) = model.journals.get_mut(&task) {
                j.set_manual(request)
            }
        });
        self.publish_capture_privacy(task, cx);
        cx.notify()
    }

    fn login_approval(&self, tab: TabId, cx: &App) -> Option<String> {
        self.approvals_for_tab(tab, cx)
            .into_iter()
            .find(login_prompt)
            .map(|prompt| prompt.approval_id().to_owned())
    }

    /// `HH:MM` of a step's screen in the reader's time zone.
    fn capture_time(&self, step: &Step) -> Option<String> {
        let time = super::presentation::local_message_time(step.at.as_deref()?)?;
        Some(match self.locale() {
            Locale::Ja => time.format("%H:%M").to_string(),
            Locale::En => time.format("%-I:%M %p").to_string(),
        })
    }

    fn verb_text(&self, verb: Verb) -> &'static str {
        self.text(match verb {
            Verb::Open => T::CaptureVerbOpen,
            Verb::Capture => T::CaptureVerbCapture,
            Verb::Click => T::CaptureVerbClick,
            Verb::Type => T::CaptureVerbType,
            Verb::Read => T::CaptureVerbRead,
            Verb::Scroll => T::CaptureVerbScroll,
            Verb::Wait => T::CaptureVerbWait,
            Verb::Other => T::CaptureVerbOther,
        })
    }

    fn doing_text(&self, verb: Verb) -> &'static str {
        self.text(match verb {
            Verb::Open => T::CaptureDoingOpen,
            Verb::Capture => T::CaptureDoingCapture,
            Verb::Click => T::CaptureDoingClick,
            Verb::Type => T::CaptureDoingType,
            Verb::Read => T::CaptureDoingRead,
            Verb::Scroll => T::CaptureDoingScroll,
            Verb::Wait => T::CaptureDoingWait,
            Verb::Other => T::CaptureDoingOther,
        })
    }
}
