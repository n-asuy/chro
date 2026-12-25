//! Samples of the window for the parity probe (`crate::parity_probe`).

use super::*;
use crate::parity_probe::{
    begin_collecting, bounds_array, busy_conditions, number_repeats, platform_name, take_collected,
    Collected, ParityInput, ParitySnapshot, ProbeElement, ProbeIdentity, ProbeSurface,
};

/// How many samples in a row must agree before a window has settled: the
/// first sample that matches the one before, then two more.
const SETTLED_STREAK: u32 = 3;

/// What a sample says about the window, compared across samples: the
/// laid-out regions and surfaces, focus, the prompt's text, and the
/// published accessibility tree, which carries every visible label, so a
/// late text change counts even when it moves no bounds.
#[derive(Clone, PartialEq)]
struct Signature {
    elements: Vec<ProbeElement>,
    surfaces: Vec<ProbeSurface>,
    focused: Option<String>,
    text: Option<String>,
    accessibility: crate::accessibility::AccessibilitySnapshot,
}

impl Signature {
    /// The parts of `next` that differ from this signature.
    fn changes(&self, next: &Self) -> Vec<crate::parity_probe::SettleCondition> {
        use crate::parity_probe::SettleCondition::*;
        [
            (self.elements != next.elements, Elements),
            (self.surfaces != next.surfaces, Surfaces),
            (self.focused != next.focused, Focus),
            (self.text != next.text, Text),
            (self.accessibility != next.accessibility, Accessibility),
        ]
        .into_iter()
        .filter_map(|(differs, condition)| differs.then_some(condition))
        .collect()
    }
}

/// The parity-only route that opens the command palette, which has no
/// route of its own.
pub const COMMAND_PALETTE_ROUTE: &str = "/view/command-palette";

/// What the previous sample saw, for the next one's settled check.
#[derive(Default)]
pub(super) struct ParityState {
    /// The window's frame count and feed revision once it was quiet.
    previous: Option<(u64, u64)>,
    /// What it reported (see [`Signature`]).
    signature: Option<Signature>,
    /// How many samples in a row were quiet and reported the signature of
    /// the sample before.
    streak: u32,
    /// A parity route was opened since the last sample.
    route_opened: bool,
    /// The window has opened a parity route: the first one is where the
    /// capture opens the window, later ones are navigation.
    opened_at_route: bool,
    /// A scene step was delivered since the last sample.
    input: bool,
    /// How many samples have started.
    samples: u64,
}

impl regions::Region {
    fn probe_name(self) -> Option<&'static str> {
        Some(match self {
            Self::TopBar => "top-bar",
            Self::Tooltip => "tooltip",
            Self::Sidebar => "sidebar",
            Self::RightDock => "right-dock",
            Self::SessionHeader(_) => "session-header",
            Self::Transcript(_) => "conversation",
            Self::Composer(_) => "composer",
            Self::Edge => "edge",
            // Structural containers lay out their children without a
            // measured box of their own.
            Self::Center | Self::Session(_) => return None,
        })
    }
}

/// How many display ticks in a row must draw no frame before a sample
/// completes: an animation does not draw on every tick.
const QUIET_RUN: u32 = 3;
/// How many display ticks a sample waits for that at most after its own
/// frame (which can lay out a measured region a second time).
const QUIET_TICKS: u32 = 60;

/// Calls `done` once `QUIET_RUN` display ticks in a row drew no frame, or
/// after `ticks` ticks, and records what the next sample compares with.
fn await_quiet(
    shell: gpui::WeakEntity<ChroShell>,
    frames: u64,
    quiet: u32,
    ticks: u32,
    done: Box<dyn FnOnce(&mut App)>,
    window: &mut Window,
) {
    window.on_next_frame(move |window, cx| {
        let now = window.frame_statistics().frames;
        let quiet = if now == frames { quiet + 1 } else { 0 };
        if quiet < QUIET_RUN && ticks > 0 {
            await_quiet(shell, now, quiet, ticks - 1, done, window);
            return;
        }
        let _ = shell.update(cx, |shell, _| {
            shell.parity.previous = Some((now, shell.feed.revision()));
        });
        done(cx);
    });
}

impl ChroShell {
    /// Stores `ui_state` keys before the backend's UI state is read, as a
    /// parity capture's client config asks: queued writes win over the
    /// backend's state when it arrives, and are stored there. Call it right
    /// after [`super::open`].
    pub fn preset_ui_state(&mut self, ui_state: serde_json::Map<String, serde_json::Value>) {
        for (key, value) in ui_state {
            self.api.set_ui_value(key, Some(value));
        }
    }

    /// Opens `route` for a parity capture, the way the web client opens its
    /// address: a session route (with its `reveal`), a view route such as
    /// `/view/settings`, or [`COMMAND_PALETTE_ROUTE`]. Nothing opens before
    /// the window has hydrated, nor while the session a route names has not
    /// loaded; `false` then tells the caller to ask again. The window is not
    /// brought forward. The sample after an opened route is never settled,
    /// even before the route's first frame. The first route is where the
    /// capture opens the window, as a page opens at its address: it records
    /// no history, so Back stays disabled; later routes are navigation.
    pub fn parity_open_route(
        &mut self,
        route: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.hydration.is_ready() {
            return false;
        }
        if route == COMMAND_PALETTE_ROUTE {
            self.open_command_palette(window, cx);
        } else if !self.show_route(route, cx) {
            return false;
        }
        if !std::mem::replace(&mut self.parity.opened_at_route, true) {
            self.land_at_route();
        }
        self.parity.previous = None;
        self.parity.signature = None;
        self.parity.streak = 0;
        self.parity.route_opened = true;
        true
    }

    /// Delivers a capture's interaction to `shell`'s window itself, so a
    /// window that is not key (one a capture keeps in the background) takes
    /// it as the platform would deliver it to a key window. Composition goes
    /// to the focused composer, the input every composing scene targets. The
    /// sample after a step is never settled. Call it outside an update of
    /// `shell`: the window's handlers update it.
    pub fn parity_input(
        shell: &Entity<Self>,
        step: &ParityInput,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<(), String> {
        match step {
            ParityInput::Key { key, modifiers } => {
                let keystroke = crate::parity_probe::keystroke(key, modifiers)
                    .ok_or_else(|| format!("unknown key {key:?}"))?;
                window.dispatch_keystroke(keystroke, cx);
            }
            ParityInput::Type { text } => {
                for character in text.chars() {
                    window.dispatch_keystroke(
                        gpui::Keystroke {
                            modifiers: gpui::Modifiers::default(),
                            key: character.to_lowercase().to_string(),
                            key_char: Some(character.to_string()),
                        },
                        cx,
                    );
                }
            }
            ParityInput::Click { x, y } => {
                let position = gpui::point(px(*x), px(*y));
                window.dispatch_event(
                    gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                        button: gpui::MouseButton::Left,
                        position,
                        modifiers: gpui::Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                        button: gpui::MouseButton::Left,
                        position,
                        modifiers: gpui::Modifiers::default(),
                        click_count: 1,
                    }),
                    cx,
                );
            }
            ParityInput::ImeCompose { text } => {
                let composer = shell
                    .read(cx)
                    .focused_composer(window, cx)
                    .ok_or("no focused composer")?;
                let end = text.encode_utf16().count();
                composer.update(cx, |composer, cx| {
                    gpui::EntityInputHandler::replace_and_mark_text_in_range(
                        composer,
                        None,
                        text,
                        Some(end..end),
                        window,
                        cx,
                    )
                });
            }
            ParityInput::Scroll {
                x,
                y,
                delta_y,
                modifiers,
            } => {
                window.dispatch_event(
                    gpui::PlatformInput::Scroll(gpui::ScrollEvent {
                        position: gpui::point(px(*x), px(*y)),
                        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(*delta_y))),
                        modifiers: crate::parity_probe::held_modifiers(modifiers),
                        ..Default::default()
                    }),
                    cx,
                );
            }
            ParityInput::Pinch { x, y, delta } => {
                window.dispatch_event(
                    gpui::PlatformInput::Pinch(gpui::PinchEvent {
                        position: gpui::point(px(*x), px(*y)),
                        delta: *delta,
                        ..Default::default()
                    }),
                    cx,
                );
            }
            ParityInput::Capture { path } => {
                let path = std::path::Path::new(path);
                if !path.is_absolute() {
                    return Err(format!("capture path {} is not absolute", path.display()));
                }
                window
                    .render_to_image(cx)
                    .map_err(|error| format!("render the window: {error}"))?
                    .save_with_format(path, image::ImageFormat::Png)
                    .map_err(|error| format!("write {}: {error}", path.display()))?;
                // A capture changes nothing on screen.
                return Ok(());
            }
            ParityInput::ImeCommit { text } => {
                let composer = shell
                    .read(cx)
                    .focused_composer(window, cx)
                    .ok_or("no focused composer")?;
                composer.update(cx, |composer, cx| {
                    gpui::EntityInputHandler::replace_text_in_range(
                        composer, None, text, window, cx,
                    )
                });
            }
        }
        shell.update(cx, |shell, cx| {
            shell.parity.input = true;
            cx.notify();
        });
        Ok(())
    }

    /// Lays the window out again and hands `done` its snapshot once that
    /// frame has painted and the window has stopped drawing.
    pub fn parity_sample(
        &mut self,
        identity: ProbeIdentity,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(ParitySnapshot, &mut App) + 'static,
    ) {
        self.parity.samples += 1;
        let sample = self.parity.samples;
        let busy = busy_conditions(
            self.parity.previous,
            std::mem::take(&mut self.parity.route_opened),
            std::mem::take(&mut self.parity.input),
            window.frame_statistics().frames,
            self.feed.revision(),
            self.hydration.is_ready(),
        );
        let window_id = window.window_handle().window_id();
        self.remeasure_regions(cx);
        begin_collecting(window_id);
        let shell = cx.entity().downgrade();
        // A next-frame callback runs before that frame draws; the one it
        // schedules runs once the frame has painted, without drawing again.
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let collected = take_collected(window_id);
                let Ok(snapshot) = shell.update(cx, |shell, cx| {
                    shell.parity_snapshot(identity, sample, busy, collected, window, cx)
                }) else {
                    return;
                };
                let frames = window.frame_statistics().frames;
                await_quiet(
                    shell,
                    frames,
                    0,
                    QUIET_TICKS,
                    Box::new(move |cx| done(snapshot, cx)),
                    window,
                );
            });
        });
    }

    /// The composer that holds keyboard focus.
    fn focused_composer(&self, window: &Window, cx: &App) -> Option<Entity<PromptInput>> {
        self.composers
            .values()
            .find(|composer| composer.read(cx).focus_handle().is_focused(window))
            .cloned()
    }

    /// The probe id of the text input that holds keyboard focus.
    fn probe_focus_owner(&self, window: &Window, cx: &App) -> Option<&'static str> {
        if self.focused_composer(window, cx).is_some() {
            return Some("composer");
        }
        let file_input = self
            .file_editor_sessions
            .values()
            .any(|editor| editor.input.read(cx).focus_handle().is_focused(window))
            || self
                .file_views
                .frontmatter_editors
                .values()
                .any(|frontmatter| {
                    frontmatter
                        .body_input
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                });
        #[cfg(not(target_arch = "wasm32"))]
        let file_input = file_input
            || self
                .file_native_editors
                .values()
                .any(|native| native.view.read(cx).focus_handle(cx).is_focused(window));
        file_input.then_some("file-editor")
    }

    /// The snapshot of the frame just drawn. `quiet` says whether the
    /// window drew and received nothing since the previous sample. It has
    /// settled once [`SETTLED_STREAK`] samples in a row were quiet and
    /// reported the [`Signature`] of the sample before: one agreeing pair
    /// can still precede a late change (a header whose text arrives after a
    /// quiet sample interval), so the window must hold still for longer.
    fn parity_snapshot(
        &mut self,
        identity: ProbeIdentity,
        sample: u64,
        (busy, frames_since): (Vec<crate::parity_probe::SettleCondition>, u64),
        collected: Collected,
        window: &Window,
        cx: &App,
    ) -> ParitySnapshot {
        let mut elements = self
            .region_views
            .borrow()
            .iter()
            .filter_map(|(key, view)| {
                Some((key.probe_name()?.to_owned(), view.read(cx).bounds.get()?))
            })
            .chain(collected.elements)
            .map(|(name, bounds)| (name, bounds_array(bounds)))
            .collect::<Vec<_>>();
        elements.sort_by(|(a, a_bounds), (b, b_bounds)| {
            a.cmp(b)
                .then(a_bounds[1].total_cmp(&b_bounds[1]))
                .then(a_bounds[0].total_cmp(&b_bounds[0]))
        });
        let (names, bounds): (Vec<_>, Vec<_>) = elements.into_iter().unzip();
        let elements: Vec<ProbeElement> = number_repeats(names)
            .into_iter()
            .zip(bounds)
            .map(|(id, bounds)| ProbeElement { id, bounds })
            .collect();
        let names = collected
            .surfaces
            .iter()
            .map(|surface| surface.name.clone());
        let surfaces: Vec<ProbeSurface> = number_repeats(names)
            .into_iter()
            .zip(&collected.surfaces)
            .map(|(id, surface)| ProbeSurface {
                id,
                bounds: bounds_array(surface.bounds),
                visible: surface.visible_region(window),
            })
            .collect();
        let focused = self.probe_focus_owner(window, cx).map(str::to_owned);
        let text = self
            .active_surface_tab()
            .and_then(|tab| self.composers.get(&tab.id))
            .map(|composer| composer.read(cx).content().to_owned());
        let signature = Signature {
            elements,
            surfaces,
            focused,
            text,
            accessibility: (*self.accessibility).clone(),
        };
        let mut changed = busy;
        if let Some(previous) = &self.parity.signature {
            changed.extend(previous.changes(&signature));
        }
        self.parity.streak =
            crate::parity_probe::settle_streak(self.parity.streak, changed.is_empty());
        let settled = self.parity.streak >= SETTLED_STREAK;
        let settle = crate::parity_probe::SettleReport {
            streak: self.parity.streak,
            required: SETTLED_STREAK,
            frames_since,
            changed,
        };
        self.parity.signature = Some(signature.clone());
        let Signature {
            elements,
            surfaces,
            focused,
            text,
            ..
        } = signature;
        let viewport = window.viewport_size();
        ParitySnapshot {
            fixture_revision: identity.fixture_revision,
            binary: identity.binary,
            platform: platform_name(host::platform()).into(),
            theme: if p::is_dark() { "dark" } else { "light" }.into(),
            locale: match self.locale() {
                Locale::En => "en",
                Locale::Ja => "ja",
            }
            .into(),
            viewport: (f32::from(viewport.width), f32::from(viewport.height)),
            scale: window.scale_factor(),
            tick_us: self.clock.monotonic().0,
            settled,
            settle,
            sample,
            focused,
            text,
            elements,
            surfaces,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{TestAppContext, VisualTestContext};

    use super::super::test_host::{open_fixture_project, open_window};
    use super::*;

    fn sample(
        shell: &Entity<ChroShell>,
        clock: &super::super::host::ManualClock,
        cx: &mut VisualTestContext,
    ) -> ParitySnapshot {
        let taken = Rc::new(RefCell::new(None));
        let sink = taken.clone();
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.parity_sample(
                    ProbeIdentity {
                        fixture_revision: "fixture".into(),
                        binary: "test".into(),
                    },
                    window,
                    cx,
                    move |snapshot, _| *sink.borrow_mut() = Some(snapshot),
                );
            });
        });
        // Display ticks until the sample completes; real time passes
        // between them, so the window's timers run as they do on screen.
        for _ in 0..(QUIET_TICKS + 10) {
            let tick = std::time::Duration::from_millis(50);
            clock.advance(tick);
            cx.executor().advance_clock(tick);
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            if taken.borrow().is_some() {
                break;
            }
        }
        cx.run_until_parked();
        let snapshot = taken.borrow_mut().take();
        snapshot.expect("the sample completes after its frame")
    }

    #[gpui::test]
    fn a_sample_names_the_painted_regions_and_settles_once_nothing_changes(
        cx: &mut TestAppContext,
    ) {
        let clock = Rc::new(super::super::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;

        let first = sample(&shell, &clock, cx);
        let names = first
            .elements
            .iter()
            .map(|element| element.id.as_str())
            .collect::<Vec<_>>();
        // A first run opens on onboarding.
        for region in ["top-bar", "sidebar", "onboarding-dialog"] {
            assert!(names.contains(&region), "{region} is reported: {names:?}");
        }
        assert!(
            first.elements.iter().all(|element| element.bounds[2] > 0.0),
            "every reported region has a laid-out width: {:?}",
            first.elements
        );
        assert_eq!(first.sample, 1);
        let second = sample(&shell, &clock, cx);
        assert_eq!(
            second.sample,
            first.sample + 1,
            "samples are numbered in order"
        );
        assert!(
            !first.settled,
            "the first sample has nothing to compare with"
        );
        assert_eq!(
            (
                first.fixture_revision.as_str(),
                first.platform.as_str(),
                first.theme.as_str()
            ),
            ("fixture", "mac", "light")
        );

        let settled = settle(&shell, &clock, cx, first);

        // The prompt and its focus are reported once typed and focused, in a
        // window past onboarding as the suite's returning clients are.
        open_fixture_project(&shell, cx);
        let settled = settle(&shell, &clock, cx, settled);
        let composer = cx
            .update(|_, cx| {
                let shell = shell.read(cx);
                shell
                    .active_surface_tab()
                    .and_then(|tab| shell.composers.get(&tab.id).cloned())
            })
            .expect("the active pane has a composer");
        cx.update(|window, cx| {
            composer.update(cx, |input, cx| {
                input.set_content("Summarize the greeting module", cx)
            });
            shell.update(cx, |shell, cx| shell.focus_active_tab_content(window, cx));
        });
        let prompted = settle(&shell, &clock, cx, settled);
        assert_eq!(
            prompted.text.as_deref(),
            Some("Summarize the greeting module")
        );
        assert_eq!(prompted.focused.as_deref(), Some("composer"));
        assert!(!ids(&prompted).contains(&"onboarding-dialog"));

        // Routes open only once the window has hydrated.
        let opened = cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.hydration = crate::hydration::HydrationState::LoadingMetadata;
                let opened = shell.parity_open_route("/view/settings", window, cx);
                shell.hydration = crate::hydration::HydrationState::Ready;
                opened
            })
        });
        assert!(!opened, "a window still hydrating holds the route");
        assert!(cx.update(|_, cx| !shell.read(cx).settings_state.settings_modal_open));
        let opened = cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.parity_open_route("/view/settings", window, cx)
            })
        });
        assert!(opened);
        let settings = settle(&shell, &clock, cx, prompted);
        assert!(
            ids(&settings).contains(&"settings-modal"),
            "{:?}",
            ids(&settings)
        );
        cx.update(|window, cx| shell.update(cx, |shell, cx| shell.close_settings(window, cx)));
        let prompted = settle(&shell, &clock, cx, settings);
        assert!(!ids(&prompted).contains(&"settings-modal"));
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                assert!(shell.parity_open_route(COMMAND_PALETTE_ROUTE, window, cx));
            })
        });
        let palette = settle(&shell, &clock, cx, prompted);
        assert!(cx.update(|_, cx| shell.read(cx).should_render_command_palette()));
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| shell.close_command_palette(window, cx))
        });
        let prompted = settle(&shell, &clock, cx, palette);

        // A file tab's view is the named file editor.
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.workspace.layout.open_tab(
                    TabKind::File {
                        path: "README.md".into(),
                        task_run_id: None,
                    },
                    OpenTabOptions::default(),
                );
                cx.notify();
            })
        });
        let file = settle(&shell, &clock, cx, prompted);
        assert!(
            file.elements
                .iter()
                .any(|element| element.id == "file-editor"),
            "the file view is reported: {:?}",
            file.elements
        );
        assert_eq!(file.text, None, "a file tab has no composer");
    }

    /// A session's header is a row of its own above the transcript, as wide
    /// as it, so the title and icon never paint over (or under) the rows.
    #[gpui::test]
    fn a_session_header_is_a_row_above_its_transcript(cx: &mut TestAppContext) {
        let clock = Rc::new(super::super::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        let first = sample(&shell, &clock, cx);
        let settled = settle(&shell, &clock, cx, first);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let task = super::super::session::optimistic_new_task_row(
                    TabId(uuid::Uuid::from_u128(7)),
                    project,
                    "Fix the build".into(),
                    chrono::Utc::now(),
                );
                let id = task.id;
                shell.api.publish_task_record(task.clone());
                shell
                    .sessions
                    .update(cx, |sessions, cx| sessions.list_tasks(vec![task], cx));
                shell.open_session(id, "Fix the build".into(), cx);
            })
        });
        let session = settle(&shell, &clock, cx, settled);
        let bounds = |name: &str| {
            session
                .elements
                .iter()
                .find(|element| element.id == name)
                .unwrap_or_else(|| panic!("{name} is reported: {:?}", ids(&session)))
                .bounds
        };
        let [header_x, header_y, header_w, header_h] = bounds("session-header");
        let [transcript_x, transcript_y, transcript_w, _] = bounds("conversation");
        assert!(header_h > 0.0);
        assert!(
            header_y + header_h <= transcript_y,
            "the header sits above the transcript: header {:?}, transcript {:?}",
            bounds("session-header"),
            bounds("conversation")
        );
        assert_eq!(
            (header_x, header_w),
            (transcript_x, transcript_w),
            "the header spans the transcript's width"
        );

        // A click on the title opens its editor in the header, filled with
        // the current title.
        let icon = cx.update(|_, cx| crate::session_icons::enabled(&shell.read(cx).draft_ui_state));
        let title_x = header_x + 12.0 + if icon { 36.0 } else { 0.0 } + 20.0;
        cx.simulate_click(
            gpui::point(px(title_x), px(header_y + header_h / 2.0)),
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        let editing = cx.update(|_, cx| {
            let shell = shell.read(cx);
            let task = TaskId::from_uuid(uuid::Uuid::from_u128(7));
            (shell.session_ui.title_editing == Some(task)).then(|| {
                shell.session_ui.title_edit_inputs[&task]
                    .read(cx)
                    .content()
                    .to_owned()
            })
        });
        assert_eq!(editing.as_deref(), Some("Fix the build"));
    }

    fn ids(snapshot: &ParitySnapshot) -> Vec<&str> {
        snapshot
            .elements
            .iter()
            .map(|element| element.id.as_str())
            .collect()
    }

    /// One agreeing pair of samples is not enough: a change that lands after
    /// it (here the prompt's text) restarts the count, and the window settles
    /// only on what it shows once it has held still for longer.
    #[gpui::test]
    fn a_change_after_an_agreeing_pair_keeps_the_window_unsettled(cx: &mut TestAppContext) {
        let clock = Rc::new(super::super::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        let first = sample(&shell, &clock, cx);
        let settled = settle(&shell, &clock, cx, first);
        assert!(settled.settled);
        let composer = cx
            .update(|_, cx| {
                let shell = shell.read(cx);
                shell
                    .active_surface_tab()
                    .and_then(|tab| shell.composers.get(&tab.id).cloned())
            })
            .expect("the Home tab has a composer");
        cx.update(|_, cx| composer.update(cx, |input, cx| input.set_content("First", cx)));
        cx.run_until_parked();
        // The window draws the change; sample until two samples agree on it.
        let drawn = sample(&shell, &clock, cx);
        assert!(!drawn.settled, "the sample after a change never settles");
        let streak = |cx: &mut VisualTestContext| cx.update(|_, cx| shell.read(cx).parity.streak);
        let mut pair = drawn;
        // The window draws for a while after a change (motion), as `settle`
        // allows for.
        for _ in 0..40 {
            if streak(cx) == 1 {
                break;
            }
            pair = sample(&shell, &clock, cx);
        }
        assert_eq!(
            streak(cx),
            1,
            "two samples agreed: quiet, and the same as the sample before"
        );
        assert_eq!(pair.text.as_deref(), Some("First"));
        assert!(!pair.settled, "one agreeing pair is not settled yet");
        // A late change lands after the agreeing pair.
        cx.update(|_, cx| composer.update(cx, |input, cx| input.set_content("Second", cx)));
        cx.run_until_parked();
        let late = sample(&shell, &clock, cx);
        assert!(!late.settled, "the late change restarted the count");
        let settled = settle(&shell, &clock, cx, late);
        assert!(settled.settled);
        assert_eq!(settled.text.as_deref(), Some("Second"));
    }

    /// The snapshot says why a window has not settled: the first sample,
    /// then nothing while it holds still, then what a change touched, then
    /// an opened route.
    #[gpui::test]
    fn the_settle_report_names_what_kept_the_window_unsettled(cx: &mut TestAppContext) {
        use crate::parity_probe::SettleCondition::*;
        let clock = Rc::new(super::super::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        let first = sample(&shell, &clock, cx);
        assert!(
            first.settle.changed.contains(&FirstSample),
            "{:?}",
            first.settle
        );
        assert_eq!((first.settle.streak, first.settle.required), (0, 3));

        let settled = settle(&shell, &clock, cx, first);
        assert!(settled.settled);
        assert_eq!(settled.settle.changed, [], "nothing broke the agreement");
        assert_eq!(settled.settle.frames_since, 0);
        assert!(settled.settle.streak >= settled.settle.required);

        let composer = cx
            .update(|_, cx| {
                let shell = shell.read(cx);
                shell
                    .active_surface_tab()
                    .and_then(|tab| shell.composers.get(&tab.id).cloned())
            })
            .expect("the Home tab has a composer");
        cx.update(|_, cx| composer.update(cx, |input, cx| input.set_content("Changed", cx)));
        cx.run_until_parked();
        let changed = sample(&shell, &clock, cx);
        assert!(!changed.settled);
        assert_eq!(changed.settle.streak, 0);
        assert!(
            changed.settle.changed.contains(&Text),
            "{:?}",
            changed.settle
        );
        assert!(
            !changed.settle.changed.contains(&Frames) || changed.settle.frames_since > 0,
            "a frames condition counts the frames: {:?}",
            changed.settle
        );
        settle(&shell, &clock, cx, changed);

        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                assert!(shell.parity_open_route("/view/settings", window, cx));
            })
        });
        cx.run_until_parked();
        let routed = sample(&shell, &clock, cx);
        assert!(
            routed.settle.changed.contains(&RouteOpened),
            "{:?}",
            routed.settle
        );
        assert!(!routed.settle.changed.contains(&FirstSample));
    }

    /// A route to a session this window has not loaded opens nothing and
    /// reports `false`, so the caller asks again once the session is there.
    #[gpui::test]
    fn a_route_to_a_session_not_loaded_yet_is_retried(cx: &mut TestAppContext) {
        let clock = Rc::new(super::super::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        // Hydrated, so only the missing session keeps the route from opening.
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                shell.hydration = crate::hydration::HydrationState::Ready;
            })
        });
        let task_id = backend_protocol::TaskId::from_uuid(uuid::Uuid::from_u128(0x101));
        let route = format!("/session?project={project}&task={task_id}");
        let open = |route: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                shell.update(cx, |shell, cx| shell.parity_open_route(route, window, cx))
            })
        };
        assert!(!open(&route, cx), "the session has not loaded yet");
        assert!(!open("/view/nowhere", cx), "an unknown view opens nothing");
        assert!(open("/", cx), "every window already shows the home");
        load_task(&shell, task_id, project, cx);
        assert!(open(&route, cx), "the loaded session opens");
        let active = cx.update(|_, cx| {
            shell
                .read(cx)
                .workspace
                .layout
                .active_tab()
                .map(|tab| tab.kind.clone())
        });
        assert!(
            matches!(active, Some(TabKind::Session { task_id: Some(id), .. }) if id == task_id),
            "{active:?}"
        );
    }

    /// Loads a fixture task into the window, as the backend's feed would.
    fn load_task(
        shell: &Entity<ChroShell>,
        task_id: backend_protocol::TaskId,
        project: backend_protocol::ProjectId,
        cx: &mut VisualTestContext,
    ) {
        let task: backend_protocol::Task = serde_json::from_value(serde_json::json!({
            "id": task_id, "slug": null, "project_id": project, "parent_task_id": null,
            "title": "Notes line", "description": null, "status": "todo", "due_at": null,
            "branch": null, "worktree_path": null, "home_dir": null, "icon": null,
            "archived_at": null, "worktree_deleted": false, "active_session_id": null,
            "awaiting_input": false, "created_at": "2026-12-01T00:00:00Z",
            "updated_at": "2026-12-01T00:00:00Z", "sort_order": 0, "last_executor": null,
            "last_summary": null, "forked_from_title": null, "delegated_from_title": null,
            "delegated_from_id": null, "note": null, "merge_state": null,
            "archive_reason": null,
        }))
        .expect("a task");
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.sessions.update(cx, |sessions, cx| {
                    let mut tasks = sessions.backend_tasks().to_vec();
                    tasks.push(task);
                    sessions.list_tasks(tasks, cx);
                });
            })
        });
    }

    /// Opening the window at a route is not navigation (decision of
    /// 2026-12-05, as a page opens at its address): Back stays disabled
    /// after the first route and what it reveals on later frames. Input
    /// ends that, and a later route is navigation.
    #[gpui::test]
    fn the_route_a_window_opens_at_records_no_history(cx: &mut TestAppContext) {
        let clock = Rc::new(super::super::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                shell.hydration = crate::hydration::HydrationState::Ready;
            })
        });
        let (first, second) = (
            backend_protocol::TaskId::from_uuid(uuid::Uuid::from_u128(0x102)),
            backend_protocol::TaskId::from_uuid(uuid::Uuid::from_u128(0x103)),
        );
        load_task(&shell, first, project, cx);
        load_task(&shell, second, project, cx);
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        };
        let can_go_back =
            |cx: &mut VisualTestContext| cx.update(|_, cx| shell.read(cx).can_navigate_back(cx));
        let open = |route: String, cx: &mut VisualTestContext| {
            assert!(cx.update(|window, cx| {
                shell.update(cx, |shell, cx| shell.parity_open_route(&route, window, cx))
            }));
        };
        draw(cx);
        open(
            format!("/session?project={project}&task={first}&reveal=file&path=src%2Fgreeting.ts"),
            cx,
        );
        draw(cx);
        assert!(
            !can_go_back(cx),
            "the home tab before the route is not behind it"
        );
        // The revealed file opens on a later frame, once its path resolves.
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.workspace.layout.open_tab(
                    TabKind::File {
                        path: "src/greeting.ts".into(),
                        task_run_id: None,
                    },
                    OpenTabOptions::default(),
                );
                cx.notify();
            })
        });
        draw(cx);
        assert!(
            matches!(
                cx.update(|_, cx| shell
                    .read(cx)
                    .active_surface_tab()
                    .map(|tab| tab.kind.clone())),
                Some(TabKind::File { .. })
            ),
            "the reveal opened the file"
        );
        assert!(
            !can_go_back(cx),
            "what the route reveals is part of opening at it"
        );
        // The user's first input ends the landing.
        cx.simulate_mouse_down(
            gpui::point(px(1.0), px(1.0)),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        open(format!("/session?project={project}&task={second}"), cx);
        draw(cx);
        assert!(can_go_back(cx), "a later route is navigation");
    }

    /// The header's `⋯` shows on every session, and the menu it opens hangs
    /// below it, flush with its right edge.
    #[gpui::test]
    fn the_session_menu_hangs_below_the_header_menu_button(cx: &mut TestAppContext) {
        let clock = Rc::new(super::super::host::ManualClock::new());
        crate::motion::land_at_once(true);
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                shell.hydration = crate::hydration::HydrationState::Ready;
            })
        });
        let task_id = backend_protocol::TaskId::from_uuid(uuid::Uuid::from_u128(0x102));
        load_task(&shell, task_id, project, cx);
        let route = format!("/session?project={project}&task={task_id}");
        assert!(cx.update(|window, cx| {
            shell.update(cx, |shell, cx| shell.parity_open_route(&route, window, cx))
        }));
        cx.run_until_parked();
        let first = sample(&shell, &clock, cx);
        let opened = settle(&shell, &clock, cx, first);
        let bounds = |snapshot: &ParitySnapshot, id: &str| {
            snapshot
                .elements
                .iter()
                .find(|element| element.id == id)
                .map(|element| element.bounds)
                .unwrap_or_else(|| panic!("{id} is painted: {:?}", ids(snapshot)))
        };
        let header = bounds(&opened, "session-header");
        let [x, y, w, h] = header.map(px);
        let button = super::super::session_header_menu_button(gpui::Bounds::new(
            gpui::point(x, y),
            gpui::size(w, h),
        ));

        let tab_id = cx.update(|_, cx| {
            shell
                .read(cx)
                .workspace
                .layout
                .active_tab()
                .map(|tab| tab.id)
                .expect("the session's tab")
        });
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.toggle_session_header_menu(tab_id, task_id, window, cx)
            })
        });
        let menu = settle(&shell, &clock, cx, opened);
        let placed = bounds(&menu, "session-menu");
        assert_eq!(
            placed[0] + placed[2],
            f32::from(button.right()),
            "{placed:?} {button:?}"
        );
        assert_eq!(
            placed[1],
            f32::from(button.bottom()) + 4.0,
            "{placed:?} {button:?}"
        );

        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.toggle_session_header_menu(tab_id, task_id, window, cx)
            })
        });
        let closed = settle(&shell, &clock, cx, menu);
        assert!(!ids(&closed).contains(&"session-menu"));
        crate::motion::land_at_once(false);
    }

    /// A focused composer on a frozen clock shows a steady caret: it asks
    /// for no blink frames, so the idle window draws nothing and settles. The caret never changes
    /// phase on a clock that stands still, and a frame every blink period
    /// kept such windows from ever holding still (W5 suite).
    #[gpui::test]
    fn a_focused_composer_on_a_frozen_clock_settles(cx: &mut TestAppContext) {
        let beneath = Rc::new(super::super::host::ManualClock::new());
        let frozen: Rc<dyn ui_core::host::Clock> = Rc::new(crate::parity_probe::FrozenClock::new(
            beneath.clone(),
            1_796_000_000_000,
            "UTC".into(),
            "en".into(),
        ));
        crate::motion::land_at_once(true);
        let (shell, mut window_cx) = open_window(frozen, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.update(|window, cx| {
            window.activate_window();
            shell.update(cx, |shell, cx| shell.focus_active_tab_content(window, cx));
        });
        cx.run_until_parked();
        let first = sample(&shell, &beneath, cx);
        let settled = settle(&shell, &beneath, cx, first);
        assert_eq!(settled.focused.as_deref(), Some("composer"));
        assert!(settled.settled);
        // Idle for two seconds, four blink periods: the window draws nothing.
        let frames = |cx: &mut VisualTestContext| {
            cx.update(|window, _| {
                assert!(
                    window.is_window_active(),
                    "the caret shows in an active window"
                );
                window.frame_statistics().frames
            })
        };
        let before = frames(cx);
        for _ in 0..40 {
            let tick = std::time::Duration::from_millis(50);
            beneath.advance(tick);
            cx.executor().advance_clock(tick);
            cx.run_until_parked();
        }
        assert_eq!(frames(cx), before, "a steady caret asks for no frames");
        crate::motion::land_at_once(false);
    }

    /// Scene steps reach a window that is not key: typed and composed text
    /// lands in the focused composer, a click lands where it is aimed, and
    /// the sample after a step is busy.
    #[gpui::test]
    fn scene_steps_reach_a_background_window(cx: &mut TestAppContext) {
        let clock = Rc::new(super::super::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.deactivate_window();
        let deliver = |step: ParityInput, cx: &mut VisualTestContext| {
            let delivered = cx.update(|window, cx| {
                assert!(
                    !window.is_window_active(),
                    "the window stays in the background"
                );
                ChroShell::parity_input(&shell, &step, window, cx)
            });
            cx.run_until_parked();
            delivered
        };
        let first = sample(&shell, &clock, cx);
        let first = settle(&shell, &clock, cx, first);
        let composer = first
            .elements
            .iter()
            .find(|element| element.id == "composer")
            .expect("a composer")
            .bounds;
        deliver(
            ParityInput::Click {
                x: composer[0] + composer[2] / 2.0,
                y: composer[1] + composer[3] / 2.0,
            },
            cx,
        )
        .expect("clicked");
        deliver(ParityInput::Type { text: "Hé".into() }, cx).expect("typed");
        let typed = sample(&shell, &clock, cx);
        assert_eq!(typed.focused.as_deref(), Some("composer"));
        assert_eq!(typed.text.as_deref(), Some("Hé"));
        assert!(!typed.settled);
        assert!(
            typed
                .settle
                .changed
                .contains(&crate::parity_probe::SettleCondition::Input),
            "{:?}",
            typed.settle
        );
        deliver(
            ParityInput::Key {
                key: "Backspace".into(),
                modifiers: vec![],
            },
            cx,
        )
        .expect("pressed");
        assert_eq!(
            deliver(
                ParityInput::Key {
                    key: "F13".into(),
                    modifiers: vec![]
                },
                cx
            ),
            Err("unknown key \"F13\"".into())
        );
        deliver(
            ParityInput::ImeCompose {
                text: "にほ".into(),
            },
            cx,
        )
        .expect("composed");
        let composing = sample(&shell, &clock, cx);
        assert_eq!(composing.text.as_deref(), Some("Hにほ"));
        deliver(
            ParityInput::ImeCommit {
                text: "日本".into(),
            },
            cx,
        )
        .expect("committed");
        let committed = sample(&shell, &clock, cx);
        assert_eq!(committed.text.as_deref(), Some("H日本"));
    }

    #[gpui::test]
    fn a_returning_client_settles_on_a_frozen_clock(cx: &mut TestAppContext) {
        let beneath = Rc::new(super::super::host::ManualClock::new());
        let frozen: Rc<dyn ui_core::host::Clock> = Rc::new(crate::parity_probe::FrozenClock::new(
            beneath.clone(),
            1_796_000_000_000,
            "UTC".into(),
            "en".into(),
        ));
        crate::motion::land_at_once(true);
        let mut returning = serde_json::Map::new();
        returning.insert(
            crate::onboarding::CURRENT_COMPLETE_KEY.into(),
            serde_json::Value::Bool(true),
        );
        let (shell, mut window_cx) = open_window(frozen, returning, cx);
        let cx = &mut window_cx;
        let first = sample(&shell, &beneath, cx);
        assert_eq!(first.tick_us, 0, "the tick stays frozen");
        let settled = settle(&shell, &beneath, cx, first);
        assert!(
            cx.update(|_, cx| !shell.read(cx).settings_state.onboarding.open),
            "the preset UI state finished onboarding"
        );
        assert!(settled.settled);
        crate::motion::land_at_once(false);
    }

    /// Samples until the window settles; a settled window keeps the layout
    /// of the sample before.
    fn settle(
        shell: &Entity<ChroShell>,
        clock: &super::super::host::ManualClock,
        cx: &mut VisualTestContext,
        mut previous: ParitySnapshot,
    ) -> ParitySnapshot {
        // A window draws a change before the next sample, as on screen.
        cx.run_until_parked();
        for _ in 0..40 {
            let next = sample(shell, clock, cx);
            if next.settled {
                assert_eq!(
                    next.elements, previous.elements,
                    "a settled window keeps its layout"
                );
                return next;
            }
            previous = next;
        }
        let state = cx.update(|window, cx| {
            let shell = shell.read(cx);
            (
                shell.parity.previous,
                window.frame_statistics().frames,
                shell.feed.revision(),
                shell.hydration.clone(),
            )
        });
        panic!("the window never settled: {state:?}");
    }
}
