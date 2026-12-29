//! The app's root: pairing, host choice, or the workspace of the active
//! desktop, which stays on screen while its connection comes and goes.
use crate::bridge::camera::{camera_access, CameraAccess, CameraPermission, QrScanner};
use crate::launch::{LaunchOptions, Screen};
use crate::screens::automations::AutomationsScreen;
use crate::screens::connecting::{connecting_page, launch_mark, unreachable_page, Unreachable};
use crate::screens::dock::{self, DockContext, DockPanel, Panels};
use crate::screens::home::launcher::{LauncherKind, ProjectLauncherScreen};
use crate::screens::home::pickers::ModelSheet;
use crate::screens::inbox::InboxScreen;
use crate::screens::onboarding::flow::{OnboardingFlow, Step};
use crate::screens::onboarding::folder_picker::FolderPickerScreen;
use crate::screens::session::SessionScreen;
use crate::screens::sessions::list::SessionListScreen;
use crate::screens::sessions::palette::SearchPalette;
use crate::screens::sessions::store::{self, ActiveWorkspace, Workspace};
use crate::screens::system::SystemContext;
use crate::services::cloud::KeepFresh;
use crate::services::connection::Connection;
use crate::services::conversation::ConversationService;
use crate::services::pairing::{HostConnection, HostLinks, PairingError, PairingSource};
use crate::shell::{
    FileLocation, FolderPickerContext, Navigator, PanelRoute, Route, ScreenFactory, Sheets, Shell,
    Tab, TabBar, Toasts,
};
use crate::store::HostRecord;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::text_input::TextInput;
use crate::ui::{
    self, footer, icon, label, nav_bar, sheet_header, sheet_menu, step_header, text, Action,
    BigButton, MenuItem,
};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, Context, Entity, IntoElement, SharedString,
    Task, WeakEntity, Window,
};
use mobile_link::client::LinkState;
use std::cell::RefCell;
use std::rc::Rc;

type OnPaired = Box<dyn Fn(HostRecord, &mut Window, &mut App)>;

/// What the app shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Pairing,
    HostList,
    /// A desktop is active, whether or not it answers.
    Workspace,
}

pub struct AppRoot {
    links: HostLinks,
    shell: Shell,
    options: LaunchOptions,
    /// The workspace's screens over the active desktop's root tabs.
    navigator: Option<Entity<Navigator>>,
    /// The right dock's services and memory for the active desktop.
    panels: Option<Rc<Panels>>,
    /// The `-ChroScreen` state is opened once, on the first connection.
    launch_applied: bool,
    /// The active desktop's connection, shared with its workspace.
    connection: Option<Entity<Connection>>,
    /// Pairing another desktop from the host list.
    adding_host: bool,
    pairing: Option<Entity<PairingScreen>>,
    /// A `chro://pair` link: shown over everything until it pairs or is dismissed.
    link_code: Option<LinkCode>,
    watch: Option<Task<()>>,
    /// The colour above the workspace's root tab (the top safe area), as the tab paints it.
    left_panel_edge: Option<gpui::Hsla>,
    /// The active desktop's settings, flags and cloud sign-in; the guard keeps the sign-in read.
    system: Option<(SystemContext, KeepFresh)>,
    /// The navigator, for the screens it builds (they pop themselves).
    navigator_slot: Rc<RefCell<Option<WeakEntity<Navigator>>>>,
    /// A settings or system screen to open once the active desktop connects (`-ChroScreen`).
    pending_screen: Option<Screen>,
    window: gpui::AnyWindowHandle,
}

/// A pairing code that arrived as a link, and whether to pair without a tap
/// (the `-chro-pair` launch option of scripted checks).
#[derive(Clone, Debug)]
pub struct LinkCode {
    pub code: String,
    pub pair_now: bool,
}

impl AppRoot {
    pub fn new(
        mut links: HostLinks,
        options: LaunchOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shell = Shell {
            sheets: cx.new(|_| Sheets::new(options.motion_scale)),
            toasts: cx.new(|_| Toasts::default()),
        };
        if matches!(options.screen, Some(Screen::HostList | Screen::HostMenu)) {
            links.activate(None);
        }
        let theme = crate::services::settings::DeviceSettings::new(links.defaults()).theme();
        crate::screens::settings::apply_theme(theme, window, cx);
        let mut root = Self {
            links,
            shell,
            options: options.clone(),
            navigator: None,
            panels: None,
            launch_applied: false,
            connection: None,
            adding_host: false,
            pairing: None,
            link_code: None,
            watch: None,
            left_panel_edge: None,
            system: None,
            navigator_slot: Rc::default(),
            pending_screen: options.screen.filter(|s| {
                matches!(
                    s,
                    Screen::Settings
                        | Screen::AgentStatus
                        | Screen::Feedback
                        | Screen::ReleaseNotes
                )
            }),
            window: window.window_handle(),
        };
        root.watch_active(cx);
        if let Some(connection) = &root.connection {
            connection.update(cx, |connection, cx| connection.launch(cx));
        }
        if let (Some(Screen::Session), Some(id)) =
            (options.screen, options.focused_session_id.clone())
        {
            cx.defer_in(window, move |root: &mut Self, window, cx| {
                if let Some(navigator) = root.navigator.clone() {
                    navigator.update(cx, |navigator, cx| {
                        navigator.reset(vec![Route::Session { id }], window, cx)
                    });
                }
            });
        }
        if let Some(code) = options.pair {
            root.open_url(&code, true, cx);
        }
        if let Some(check) = options.bridge_check {
            cx.defer_in(window, move |root: &mut Self, window, cx| {
                crate::bridge::check::run(check, &root.shell, window, cx)
            });
        }
        if options.screen == Some(Screen::HostMenu) {
            if let Some(host) = root.links.hosts().into_iter().next() {
                cx.defer_in(window, move |root: &mut Self, _, cx| {
                    root.show_host_menu(host, cx)
                });
            }
        }
        root
    }

    pub fn shell(&self) -> &Shell {
        &self.shell
    }

    /// What Settings, Agent status and Feedback need of the active desktop
    /// (`crate::screens::system::open_settings` and the others).
    pub fn system(&self) -> Option<SystemContext> {
        self.system.as_ref().map(|(context, _)| context.clone())
    }

    /// The workspace's navigation stack, while a desktop is active.
    pub fn navigator(&self) -> Option<Entity<Navigator>> {
        self.navigator.clone()
    }

    /// Opens the `-ChroScreen` settings or system screen.
    fn open_pending_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(screen), Some(context)) = (self.pending_screen.take(), self.system()) else {
            return;
        };
        use crate::screens::system::{
            open_agent_status, open_feedback, open_release_notes, open_settings,
        };
        match screen {
            Screen::Settings => open_settings(&context, self.options.settings_pane, window, cx),
            Screen::AgentStatus => open_agent_status(&context, cx),
            Screen::Feedback => open_feedback(&context, cx),
            Screen::ReleaseNotes => {
                if let Some(navigator) = &self.navigator {
                    open_release_notes(navigator, window, cx);
                }
            }
            // The host list and the workspace's own screens open elsewhere.
            Screen::HostList
            | Screen::HostMenu
            | Screen::List
            | Screen::Inbox
            | Screen::Automations
            | Screen::Palette
            | Screen::Home
            | Screen::NewSessionModel
            | Screen::OnboardingAgent
            | Screen::NewChat
            | Screen::WorkspacePicker
            | Screen::Session
            | Screen::DockFiles
            | Screen::DockSearch
            | Screen::SourceControl
            | Screen::Diff
            | Screen::File
            | Screen::Gallery
            | Screen::Skills => {}
        }
    }

    /// The menu a long press on a desktop opens: connect, or forget it here.
    fn show_host_menu(&mut self, host: HostRecord, cx: &mut Context<Self>) {
        let menu = HostMenu {
            host,
            root: cx.entity().downgrade(),
            sheets: self.shell.sheets.clone(),
            confirming: false,
        };
        let view: AnyView = cx.new(|_| menu).into();
        self.shell
            .sheets
            .update(cx, |sheets, cx| sheets.present(view, false, cx));
    }

    /// The screens of the active desktop's workspace. A route whose screen is
    /// not built here is not offered (§33.8).
    fn screen_factory(&self, panels: Option<Rc<Panels>>) -> ScreenFactory {
        let navigator = self.navigator_slot.clone();
        let client = self.links.active().map(|active| active.client.clone());
        let shell = self.shell.clone();
        let system = self.system();
        let has = {
            let (navigator, client, panels) =
                (navigator.clone(), client.is_some(), panels.is_some());
            Rc::new(move |route: &Route, cx: &App| match route {
                Route::Panel(PanelRoute::ReleaseNotes) => navigator.borrow().is_some(),
                Route::Session { .. } => client,
                Route::Panel(_) => panels,
                Route::Home { .. } | Route::NewSession { .. } | Route::FolderPicker(_) => {
                    crate::screens::sessions::store::active(cx).is_some()
                }
            })
        };
        let build = Rc::new(move |route: &Route, window: &mut Window, cx: &mut App| {
            if let Route::Panel(PanelRoute::ReleaseNotes) = route {
                let navigator = navigator.borrow().clone()?;
                return Some(crate::screens::system::release_notes_screen(navigator, cx));
            }
            if let Route::Session { id } = route {
                let service = ConversationService::new(client.clone()?);
                let shell = shell.clone();
                let id = id.clone();
                // The navigator is looked up when Back is pressed: the factory
                // may run while the root is being updated.
                let back: crate::screens::session::OnBack =
                    Rc::new(|window: &mut Window, cx: &mut App| {
                        if let Some(navigator) = workspace_navigator(window, cx) {
                            navigator.update(cx, |navigator, cx| navigator.pop(cx));
                        }
                    });
                let context = crate::screens::session::SessionContext {
                    service,
                    shell,
                    on_back: back,
                    panels: panels.clone(),
                    system: system.clone(),
                };
                return Some(
                    cx.new(|cx| SessionScreen::new(id, context, window, cx))
                        .into(),
                );
            }
            if let Route::Panel(route) = route {
                return panels
                    .as_ref()
                    .and_then(|panels| dock::screen(route, panels, cx));
            }
            let workspace = crate::screens::sessions::store::active(cx)?;
            match route {
                Route::Home { project_id } | Route::NewSession { project_id } => {
                    let kind = if matches!(route, Route::Home { .. }) {
                        LauncherKind::Home
                    } else {
                        LauncherKind::NewSession
                    };
                    let project_id = project_id.clone();
                    Some(
                        cx.new(|cx| {
                            ProjectLauncherScreen::new(workspace, project_id, kind, window, cx)
                        })
                        .into(),
                    )
                }
                Route::FolderPicker(_) => {
                    let (cancel, opened) = (workspace.downgrade(), workspace.downgrade());
                    Some(
                        cx.new(|cx| {
                            FolderPickerScreen::new(
                                workspace,
                                Rc::new(move |_, cx| store::pop(&cancel, cx)),
                                Rc::new(move |project, window, cx| {
                                    let route = Route::Home {
                                        project_id: project.id,
                                    };
                                    store::reset(&opened, vec![route], window, cx);
                                }),
                                cx,
                            )
                        })
                        .into(),
                    )
                }
                Route::Session { .. } | Route::Panel(_) => None,
            }
        });
        ScreenFactory { has, build }
    }

    /// The right dock's services for the active desktop (other screens open the dock with them).
    pub fn panels(&self) -> Option<Rc<Panels>> {
        self.panels.clone()
    }

    /// Opens the state a screenshot names (`-ChroScreen` with `-ChroProject`,
    /// `-ChroFocus` and `-ChroPath`), once.
    fn apply_launch_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(panels), Some(navigator)) = (self.panels.clone(), self.navigator.clone()) else {
            return;
        };
        if self.launch_applied {
            return;
        }
        self.launch_applied = true;
        let options = self.options.clone();
        let Some(project) = options.project.clone() else {
            return;
        };
        let session = options.focused_session_id.clone();
        let path = options.path.clone().unwrap_or_default();
        let dock_on = |panel| DockContext::new(project.clone(), session.clone(), Some(panel));
        let push = |route: PanelRoute, window: &mut Window, cx: &mut Context<Self>| {
            navigator.update(cx, |n, cx| n.reset(vec![Route::Panel(route)], window, cx));
        };
        match options.screen {
            Some(Screen::DockFiles) => dock::present(&panels, dock_on(DockPanel::Files), cx),
            Some(Screen::DockSearch) => dock::present(&panels, dock_on(DockPanel::Search), cx),
            Some(Screen::SourceControl) => {
                dock::present(&panels, dock_on(DockPanel::SourceControl), cx)
            }
            Some(Screen::Diff) => {
                if let Some(session) = session.clone() {
                    let path = (!path.is_empty()).then_some(path);
                    push(
                        PanelRoute::Diff {
                            session_id: session,
                            path,
                        },
                        window,
                        cx,
                    );
                }
            }
            Some(Screen::File) => push(
                PanelRoute::File(FileLocation {
                    project_id: project.clone(),
                    session_id: session.clone(),
                    path,
                    line: None,
                }),
                window,
                cx,
            ),
            Some(Screen::Gallery) => push(
                PanelRoute::Gallery {
                    project_id: project.clone(),
                    session_id: session.clone(),
                },
                window,
                cx,
            ),
            Some(Screen::Skills) => push(
                PanelRoute::Skills {
                    project_id: project.clone(),
                },
                window,
                cx,
            ),
            // The other launch screens are opened by their own areas.
            _ => {}
        }
    }

    pub fn phase(&self) -> Phase {
        if self.link_code.is_some() {
            return Phase::Pairing;
        }
        if self.links.active().is_none() {
            return if self.links.hosts().is_empty() || self.adding_host {
                Phase::Pairing
            } else {
                Phase::HostList
            };
        }
        Phase::Workspace
    }

    /// The active desktop's connection as the screens show it.
    fn shown_connection(&self, cx: &App) -> Option<HostConnection> {
        Some(self.connection.as_ref()?.read(cx).shown())
    }

    /// Follows the active link's state; on each connection, records the
    /// desktop's machine name on its row.
    fn watch_active(&mut self, cx: &mut Context<Self>) {
        let root = cx.entity();
        self.panels = self.links.active().map(|active| {
            Panels::new(
                active.client.clone(),
                self.shell.clone(),
                self.links.defaults(),
                cx,
            )
        });
        let navigator_slot = self.navigator_slot.clone();
        self.system = self.links.active().map(|active| {
            let (context, keep_fresh) = SystemContext::new(
                active.client.clone(),
                self.shell.clone(),
                self.links.defaults(),
            );
            (context.with_navigator(navigator_slot), keep_fresh)
        });
        let factory = self.screen_factory(self.panels.clone());
        let scale = self.options.motion_scale;
        let shell = self.shell.clone();
        let system = self.system();
        let opened = self.links.active().map(|active| {
            let client = active.client.clone();
            let tabs = cx.new(|cx| WorkspaceRoot::new(root.clone(), client, shell, system, cx));
            let connection = tabs.read(cx).workspace.read(cx).connection.clone();
            cx.observe(&connection, |_, _, cx| cx.notify()).detach();
            let navigator =
                cx.new(|_| Navigator::new(tabs.into(), factory).with_motion_scale(scale));
            cx.observe(&navigator, |_, _, cx| cx.notify()).detach();
            (navigator, connection)
        });
        (self.navigator, self.connection) = opened.unzip();
        *self.navigator_slot.borrow_mut() = self.navigator.as_ref().map(Entity::downgrade);
        if let (Some(panels), Some(navigator)) = (&self.panels, &self.navigator) {
            panels.set_navigator(navigator.downgrade());
        }
        self.watch = self.links.active().map(|active| {
            let client = active.client.clone();
            let mut states = client.link().states();
            cx.spawn(async move |this, cx| loop {
                let connected = *states.borrow_and_update() == LinkState::Connected;
                if connected {
                    let status = client.request("status.get", serde_json::json!({})).await;
                    let machine = status
                        .ok()
                        .and_then(|s| s["machineName"].as_str().map(str::to_owned));
                    if this
                        .update(cx, |this, _| this.links.mark_connected(machine))
                        .is_err()
                    {
                        return;
                    }
                }
                if this
                    .update(cx, |this, cx| {
                        cx.notify();
                        if connected && this.pending_screen.is_some() {
                            let window = this.window;
                            cx.defer(move |cx| {
                                window
                                    .update(cx, |root, window, cx| {
                                        if let Ok(root) = root.downcast::<AppRoot>() {
                                            root.update(cx, |root, cx| {
                                                root.open_pending_screen(window, cx)
                                            });
                                        }
                                    })
                                    .ok();
                            });
                        }
                    })
                    .is_err()
                {
                    return;
                }
                if states.changed().await.is_err() {
                    return;
                }
            })
        });
        cx.notify();
    }

    fn activate(&mut self, host_id: Option<String>, cx: &mut Context<Self>) {
        self.links.activate(host_id.as_deref());
        if host_id.is_some() {
            self.adding_host = false;
            self.link_code = None;
            self.pairing = None;
        }
        self.watch_active(cx);
    }

    /// A `chro://pair?code=` link: the pairing screen opens over whatever is
    /// shown with the code filled in; tapping Pair confirms it.
    pub fn open_url(&mut self, url: &str, pair_now: bool, cx: &mut Context<Self>) {
        let lowered = url.trim().to_ascii_lowercase();
        if !lowered.starts_with("chro://pair") {
            return;
        }
        self.link_code = Some(LinkCode {
            code: url.trim().to_owned(),
            pair_now,
        });
        self.pairing = None;
        cx.notify();
    }

    fn reconnect(&mut self, cx: &mut Context<Self>) {
        self.links.reconnect();
        self.watch_active(cx);
    }

    fn remove(&mut self, host_id: &str, cx: &mut Context<Self>) {
        self.links.remove(host_id);
        self.watch_active(cx);
    }

    fn pairing_screen(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<PairingScreen> {
        if let Some(screen) = &self.pairing {
            return screen.clone();
        }
        let root = cx.entity().downgrade();
        let pairing = self.links.pairing();
        let can_go_back = !self.links.hosts().is_empty() || self.link_code.is_some();
        let link = self.link_code.clone();
        let camera = camera_access(self.options.camera);
        let screen = cx.new(|cx| {
            PairingScreen::new(
                pairing,
                camera,
                can_go_back,
                link,
                Box::new({
                    let root = root.clone();
                    move |host, _, cx| {
                        root.update(cx, |root, cx| root.activate(Some(host.id), cx))
                            .ok();
                    }
                }),
                Box::new(move |_, cx| {
                    root.update(cx, |root, cx| {
                        root.adding_host = false;
                        root.link_code = None;
                        root.pairing = None;
                        cx.notify();
                    })
                    .ok();
                }),
                window,
                cx,
            )
        });
        self.pairing = Some(screen.clone());
        screen
    }
}

impl Render for AppRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let insets = window.insets().effective();
        let shown = self.shown_connection(cx);
        if self.phase() == Phase::Workspace && shown == Some(HostConnection::Connected) {
            self.apply_launch_screen(window, cx);
        }
        let content = match (self.phase(), &self.navigator) {
            (Phase::Pairing, _) => self.pairing_screen(window, cx).into_any_element(),
            (Phase::HostList, _) => self.host_list(cx).into_any_element(),
            (Phase::Workspace, Some(_)) if self.is_launching(cx) => {
                launch_mark(cx).into_any_element()
            }
            (Phase::Workspace, Some(navigator)) => navigator.clone().into_any_element(),
            (Phase::Workspace, None) => div().into_any_element(),
        };
        // The workspace's stack pads its own screens at the bottom: the root
        // tabs reach the window's edge, under their bar.
        let stack_shown = self.phase() == Phase::Workspace && self.navigator.is_some();
        let bottom = if stack_shown { px(0.) } else { insets.bottom };
        // The root tab's own colour reaches the top edge while it is on top.
        let panel_on_top = self.phase() == Phase::Workspace
            && self
                .navigator
                .as_ref()
                .is_some_and(|nav| nav.read(cx).top().is_none());
        let background = match (self.phase(), self.left_panel_edge) {
            (Phase::HostList, _) => p.muted,
            (_, Some(edge)) if panel_on_top => edge,
            _ => p.bg,
        };
        div()
            .relative()
            .size_full()
            .bg(background)
            .font_family(crate::theme::FAMILY)
            .line_height(gpui::relative(crate::theme::NATURAL_LINE_HEIGHT))
            .text_color(p.fg)
            .child(div().size_full().pt(insets.top).pb(bottom).child(content))
            .child(crate::bridge::native::cover_marker(
                self.shell.sheets.read(cx).is_presented(),
            ))
            .child(self.shell.sheets.clone())
            .child(self.shell.toasts.clone())
    }
}

impl AppRoot {
    fn is_launching(&self, cx: &App) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| connection.read(cx).is_launching())
    }

    /// The desktops this phone has paired with. Tap one to connect; + pairs another.
    fn host_list(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let hosts = self.links.hosts();
        let add = ui::icon_button("pair-new", "plus", cx, {
            let root = cx.entity().downgrade();
            move |_, _, cx| {
                root.update(cx, |root, cx| {
                    root.adding_host = true;
                    cx.notify();
                })
                .ok();
            }
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(nav_bar("Desktops", None, Some(add.into_any_element()), cx))
            .child(
                div()
                    .id("hosts")
                    .flex_1()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(8.))
                    .pt(px(8.))
                    .children(hosts.into_iter().map(|host| self.host_row(host, &p, cx))),
            )
    }

    fn host_row(
        &self,
        host: HostRecord,
        p: &crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = host.id.clone();
        div()
            .id(SharedString::from(format!("host-{}", host.id)))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(8.))
            .min_h(px(56.))
            .rounded(px(6.))
            .active(|s| s.bg(p.pressed))
            .child(
                div()
                    .w(px(32.))
                    .flex()
                    .justify_center()
                    .child(icon("monitor", 20., p.t300)),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(label(text::ROW_TITLE, p.fg, host.name.clone()))
                    .child(label(text::ROW_SUBLINE, p.t400, host.endpoint.to_string())),
            )
            .when_some(host.last_connected, |row, last| {
                row.child(label(text::ROW_TRAILING, p.t400, relative_time(last)))
            })
            .on_click(cx.listener(move |root, _, _, cx| root.activate(Some(id.clone()), cx)))
            .on_aux_click(cx.listener(move |root, event: &gpui::ClickEvent, _, cx| {
                if event.is_secondary() {
                    root.show_host_menu(host.clone(), cx);
                }
            }))
    }
}

/// The navigation stack of the window's workspace, for a screen's Back.
fn workspace_navigator(window: &Window, cx: &App) -> Option<Entity<Navigator>> {
    let root = window.root::<AppRoot>().flatten()?;
    root.read(cx).navigator.clone()
}

/// "now", "5m", "3h", "2d": the row's last-connected time.
pub fn relative_time(at: std::time::SystemTime) -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(at)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match seconds {
        0..60 => "now".into(),
        60..3600 => format!("{}m", seconds / 60),
        3600..86400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    }
}

/// What the pairing screen shows.
#[derive(Clone, Debug, PartialEq)]
pub enum PairingPhase {
    Scanning,
    Pasting,
    Connecting(PairingSource),
    Failed(PairingError, PairingSource),
}

impl PairingPhase {
    /// Without a camera there is nothing to scan, so the code field is the
    /// screen; a pasted code that failed stays in its field with the error
    /// under it.
    pub fn shows_code_field(&self, camera: CameraPermission) -> bool {
        match self {
            Self::Pasting | Self::Failed(_, PairingSource::Paste | PairingSource::Link) => true,
            Self::Scanning => camera == CameraPermission::Unavailable,
            Self::Connecting(_) | Self::Failed(_, PairingSource::Camera) => false,
        }
    }

    /// The failure of a code typed or pasted into the field.
    pub fn paste_failure(&self) -> Option<&PairingError> {
        match self {
            Self::Failed(error, PairingSource::Paste | PairingSource::Link) => Some(error),
            _ => None,
        }
    }
}

/// Pairing a desktop: scan the QR from Settings → Mobile, or paste its code.
/// Shows the pairing log while connecting and the failure with a retry.
pub struct PairingScreen {
    pairing: crate::services::pairing::Pairing,
    input: Entity<TextInput>,
    phase: PairingPhase,
    log: Vec<String>,
    can_go_back: bool,
    /// Where a code in the field came from: a `chro://pair` link, or typed and pasted.
    field_source: PairingSource,
    last_code: Option<(String, PairingSource)>,
    camera: Rc<dyn CameraAccess>,
    camera_state: CameraPermission,
    scanner: Option<QrScanner>,
    on_paired: OnPaired,
    on_back: Action,
    attempt: Option<Task<()>>,
    scanning: Option<Task<()>>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl PairingScreen {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pairing: crate::services::pairing::Pairing,
        camera: Rc<dyn CameraAccess>,
        can_go_back: bool,
        link: Option<LinkCode>,
        on_paired: OnPaired,
        on_back: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = TextInput::build(cx, "chro://pair?code=... or paste the code");
        input.update(cx, |input, cx| {
            input.set_bare(true);
            if let Some(link) = &link {
                input.set_content(link.code.clone(), cx);
            }
        });
        let subscriptions = vec![
            cx.observe(&input, |this: &mut Self, _, cx| {
                // Editing a code that failed brings back the plain field.
                if this.phase.paste_failure().is_some() {
                    this.phase = PairingPhase::Pasting;
                }
                cx.notify();
            }),
            // Camera access may have changed in Settings while the app was away.
            cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                if window.is_window_active() {
                    this.camera_state = this.camera.permission();
                    cx.notify();
                }
            }),
        ];
        if link.as_ref().is_some_and(|l| l.pair_now) {
            cx.defer_in(window, |this: &mut Self, window, cx| {
                this.pair_field(window, cx)
            });
        }
        let mut screen = Self {
            camera_state: camera.permission(),
            camera,
            field_source: if link.is_some() {
                PairingSource::Link
            } else {
                PairingSource::Paste
            },
            pairing,
            input,
            phase: PairingPhase::Scanning,
            log: Vec::new(),
            can_go_back,
            last_code: None,
            scanner: None,
            on_paired,
            on_back,
            attempt: None,
            scanning: None,
            _subscriptions: subscriptions,
        };
        if link.is_some() {
            screen.paste(window, cx);
        } else if screen.shows_code_field() {
            screen.focus_field(window, cx);
        }
        screen
    }

    pub fn phase(&self) -> &PairingPhase {
        &self.phase
    }

    pub fn camera_state(&self) -> CameraPermission {
        self.camera_state
    }

    fn shows_code_field(&self) -> bool {
        self.phase.shows_code_field(self.camera_state)
    }

    fn focus_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.input.read(cx).focus_handle();
        window.focus(&focus, cx);
        window.request_virtual_keyboard();
    }

    /// The code field, focused.
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.phase = PairingPhase::Pasting;
        self.focus_field(window, cx);
        cx.notify();
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        self.phase = PairingPhase::Scanning;
        if let Some(scanner) = &self.scanner {
            scanner.set_running(true);
        }
        cx.notify();
    }

    /// Asks for the camera; the screen follows the answer.
    fn request_camera(&mut self, cx: &mut Context<Self>) {
        let request = self.camera.request();
        cx.spawn(async move |this, cx| {
            let state = request.await;
            let _ = this.update(cx, |this, cx| {
                this.camera_state = state;
                cx.notify();
            });
        })
        .detach();
    }

    /// The viewfinder, opened when the camera may be used; codes it reads pair.
    fn scanner(&mut self, window: &mut Window, cx: &mut Context<Self>) -> &QrScanner {
        if self.scanner.is_none() {
            let (scanner, mut codes) = QrScanner::new(window);
            let handle = window.window_handle();
            self.scanning = Some(cx.spawn(async move |this, cx| {
                use futures::StreamExt;
                while let Some(code) = codes.next().await {
                    let paired = handle.update(cx, |_, window, cx| {
                        this.update(cx, |this, cx| {
                            if this.phase == PairingPhase::Scanning {
                                this.pair(code, PairingSource::Camera, window, cx);
                            }
                        })
                    });
                    if !matches!(paired, Ok(Ok(()))) {
                        return;
                    }
                }
            }));
            self.scanner = Some(scanner);
        }
        self.scanner.as_ref().expect("the scanner was just opened")
    }

    fn pair_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let code = self.input.read(cx).content().trim().to_owned();
        if !code.is_empty() {
            self.pair(code, self.field_source, window, cx);
        }
    }

    fn pair(
        &mut self,
        code: String,
        source: PairingSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(scanner) = &self.scanner {
            scanner.set_running(false);
        }
        self.last_code = Some((code.clone(), source));
        self.phase = PairingPhase::Connecting(source);
        self.log.clear();
        let (lines, mut incoming) = futures::channel::mpsc::unbounded::<String>();
        let pairing = self.pairing.clone();
        let window_handle = window.window_handle();
        self.attempt = Some(cx.spawn(async move |this, cx| {
            let attempt = pairing.pair(code, source, move |line| {
                let _ = lines.unbounded_send(line);
            });
            let log = async {
                use futures::StreamExt;
                while let Some(line) = incoming.next().await {
                    let added = this.update(cx, |this, cx| {
                        this.log.push(line);
                        cx.notify();
                    });
                    if added.is_err() {
                        return;
                    }
                }
            };
            let (result, ()) = futures::join!(attempt, log);
            match result {
                Ok(host) => {
                    // The last log lines stay readable for a moment.
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(450))
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        let _ = window_handle
                            .update(cx, |_, window, cx| (this.on_paired)(host, window, cx));
                    });
                }
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.phase = PairingPhase::Failed(error, source);
                        cx.notify();
                    });
                }
            }
        }));
        cx.notify();
    }

    /// Scanning again after a camera failure; the same code again otherwise.
    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.last_code.clone() {
            Some((code, source)) if source != PairingSource::Camera => {
                self.pair(code, source, window, cx)
            }
            _ => self.scan(cx),
        }
    }
}

impl Render for PairingScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let back: Option<Action> = self.can_go_back.then(|| {
            let this = cx.entity().downgrade();
            Box::new(move |window: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    this.attempt = None;
                    (this.on_back)(window, cx);
                })
                .ok();
            }) as Action
        });
        if let Some(scanner) = &self.scanner {
            scanner.set_running(self.phase == PairingPhase::Scanning);
        }
        let content = if self.shows_code_field() {
            self.pasting(window, cx).into_any_element()
        } else {
            match self.phase.clone() {
                PairingPhase::Connecting(_) => self.connecting(cx).into_any_element(),
                PairingPhase::Failed(error, _) => self.failed(&error, cx).into_any_element(),
                PairingPhase::Scanning | PairingPhase::Pasting => {
                    self.scanning(window, cx).into_any_element()
                }
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(nav_bar("", back, None, cx))
            .child(content)
            .child(privacy_policy_link(cx))
    }
}

/// The privacy policy under every pairing step: before a desktop is paired,
/// this screen is all the app shows.
fn privacy_policy_link(cx: &App) -> impl IntoElement {
    use crate::screens::system::{open_privacy_policy, PRIVACY_POLICY};
    let p = cx.palette();
    div().flex().justify_center().child(
        div()
            .id("privacy-policy")
            .debug_selector(|| "privacy-policy".into())
            .h(px(44.))
            .px(px(12.))
            .flex()
            .items_center()
            .text_style(TextStyle::new(13.))
            .text_color(p.t300)
            .active(|s| s.opacity(0.6))
            .child(PRIVACY_POLICY)
            .on_click(|_, _, cx| open_privacy_policy(cx)),
    )
}

impl PairingScreen {
    fn scanning(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = div().flex_1().flex().flex_col();
        match self.camera_state {
            CameraPermission::Granted => {
                let viewfinder = self.scanner(window, cx).element();
                screen
                    .child(step_header(
                        "Pair with desktop",
                        Some("Scan the QR code from Chro on your desktop.".into()),
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .px(px(20.))
                            .pt(px(18.))
                            .child(instruction(1, "Open Chro on your computer", cx))
                            .child(instruction(2, "Go to Settings → Mobile", cx))
                            .child(instruction(3, "Scan the QR code", cx)),
                    )
                    .child(
                        div().px(px(20.)).pt(px(20.)).w_full().child(
                            div()
                                .id("camera-viewfinder")
                                .w_full()
                                .aspect_ratio(1.)
                                .rounded(px(12.))
                                .bg(gpui::black())
                                .child(viewfinder),
                        ),
                    )
                    .child(div().flex_1())
                    .child(footer([BigButton::new(
                        "paste-instead",
                        "Or paste pairing code",
                    )
                    .outline()
                    .on_click(cx.listener(|this, _, window, cx| this.paste(window, cx)))
                    .into_any_element()]))
            }
            CameraPermission::Undetermined
            | CameraPermission::Denied
            | CameraPermission::Unavailable => {
                let denied = self.camera_state == CameraPermission::Denied;
                let ask = if denied {
                    BigButton::new("open-settings", "Open Settings")
                        .on_click(|_, _, cx| cx.open_url("app-settings:"))
                } else {
                    BigButton::new("camera-continue", "Continue")
                        .on_click(cx.listener(|this, _, _, cx| this.request_camera(cx)))
                };
                screen
                    .child(step_header(
                        if denied {
                            "Camera Access Disabled"
                        } else {
                            "Pair with desktop"
                        },
                        Some(if denied {
                            "Enable camera access in Settings, or paste the pairing code instead.".into()
                        } else {
                            "Scan the QR code from Chro on your desktop, or paste the pairing code instead.".into()
                        }),
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(footer([
                        ask.into_any_element(),
                        BigButton::new("paste-instead", "Paste code instead")
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| this.paste(window, cx)))
                            .into_any_element(),
                    ]))
            }
        }
    }

    fn pasting(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let failure = self.phase.paste_failure().map(PairingError::message);
        let focused = self.input.read(cx).focus_handle().is_focused(window);
        let has_code = !self.input.read(cx).content().trim().is_empty();
        let camera = self.camera_state != CameraPermission::Unavailable;
        let border = if failure.is_some() {
            p.destructive.opacity(0.6)
        } else if focused {
            p.primary.opacity(0.6)
        } else {
            p.border
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .child(step_header(
                "Paste pairing code",
                Some(if camera {
                    "Copy the code shown under the QR on your computer.".into()
                } else {
                    "This device has no camera. Paste the pairing code shown under the QR on your computer.".into()
                }),
                cx,
            ))
            .child({
                let focus = self.input.read(cx).focus_handle();
                let press_input = self.input.clone();
                div()
                    .id("pairing-code-field")
                    .relative()
                    .mx(px(20.))
                    .mt(px(18.))
                    .min_h(px(48.))
                    .pl(px(12.))
                    .pr(px(4.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(border)
                    .overflow_hidden()
                    .child(crate::ui::long_press::long_press_target(
                        move |window, cx| {
                            press_input.update(cx, |input, cx| input.open_edit_menu(window, cx));
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_style(text::BODY)
                            .child(self.input.clone()),
                    )
                    .on_click(move |_, window, cx| {
                        window.focus(&focus, cx);
                        window.request_virtual_keyboard();
                    })
            })
            .when_some(failure, |screen, message| {
                screen
                    .child(
                        div()
                            .px(px(20.))
                            .pt(px(8.))
                            .text_style(TextStyle::new(13.).line_height(1.45))
                            .text_color(p.destructive)
                            .child(message),
                    )
                    .when(!self.log.is_empty(), |screen| screen.child(self.pairing_log(cx)))
            })
            .child(div().flex_1())
            .child(footer(
                [BigButton::new("pair", "Pair")
                    .enabled(has_code)
                    .on_click(cx.listener(|this, _, window, cx| this.pair_field(window, cx)))
                    .into_any_element()]
                .into_iter()
                .chain(camera.then(|| {
                    BigButton::new("scan-instead", "Scan QR code instead")
                        .icon("scan-qr-code")
                        .outline()
                        .on_click(cx.listener(|this, _, _, cx| this.scan(cx)))
                        .into_any_element()
                })),
            ))
    }

    fn connecting(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .px(px(20.))
                    .pt(px(14.))
                    .child(fluid_ui::spinner::spinner(p.primary, 18.))
                    .child(
                        div()
                            .text_style(text::STEP_TITLE)
                            .text_color(p.fg)
                            .child("Connecting…"),
                    ),
            )
            .child(self.pairing_log(cx))
    }

    fn failed(&self, error: &PairingError, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .child(step_header("Couldn't pair", None, cx))
            .child(
                div()
                    .mx(px(20.))
                    .mt(px(18.))
                    .px(px(14.))
                    .py(px(6.))
                    .rounded(px(4.))
                    .bg(p.destructive.opacity(0.1))
                    .border_1()
                    .border_color(p.destructive.opacity(0.4))
                    .text_style(TextStyle::new(15.).line_height(1.625))
                    .text_color(p.destructive)
                    .child(error.message()),
            )
            .when(!self.log.is_empty(), |screen| {
                screen.child(self.pairing_log(cx))
            })
            .child(div().flex_1())
            .child(footer([
                BigButton::new("try-again", "Try Again")
                    .on_click(cx.listener(|this, _, window, cx| this.retry(window, cx)))
                    .into_any_element(),
                BigButton::new("paste-instead", "Paste code instead")
                    .outline()
                    .on_click(cx.listener(|this, _, window, cx| this.paste(window, cx)))
                    .into_any_element(),
            ]))
    }

    fn pairing_log(&self, cx: &App) -> impl IntoElement {
        let p = cx.palette().clone();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(20.))
            .pt(px(20.))
            .child(label(
                TextStyle::new(12.).weight(500.),
                p.t300,
                "PAIRING LOG",
            ))
            .children(
                self.log
                    .iter()
                    .map(|line| label(TextStyle::new(12.5).mono(), p.t200, line.clone())),
            )
    }
}

/// A numbered step of the scanning instructions.
fn instruction(number: u8, content: &'static str, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(p.bg80)
                .text_style(TextStyle::new(12.).weight(600.))
                .text_color(p.t300)
                .child(number.to_string()),
        )
        .child(
            div()
                .text_style(TextStyle::new(15.))
                .text_color(p.fg)
                .child(content),
        )
}

/// The root of the workspace's navigation stack: the selected tab under the
/// tab bar (or the first-launch page when no project is open), onboarding
/// while the desktop is not set up, and the refusal banner over a desktop
/// that will not talk to this phone.
pub struct WorkspaceRoot {
    root: Entity<AppRoot>,
    workspace: Entity<Workspace>,
    client: crate::services::Client,
    list: Entity<SessionListScreen>,
    /// The other tabs' screens, each built when its tab is first shown and
    /// kept, so a tab is found as it was left.
    inbox: Option<Entity<InboxScreen>>,
    automations: Option<Entity<AutomationsScreen>>,
    search: Option<AnyView>,
    /// The bar, and the task that follows the taps on the system's one.
    tab_bar: Option<(TabBar, Task<()>)>,
    onboarding: Onboarding,
    launch_applied: bool,
}

/// Whether the active desktop finished its first-run setup.
enum Onboarding {
    /// Not asked yet: the desktop has not answered.
    Unknown,
    Checking {
        _task: Task<()>,
    },
    Needed(Entity<OnboardingFlow>),
    Complete,
}

/// How long to wait before asking again when the check went unanswered.
const ONBOARDING_RETRY: std::time::Duration = std::time::Duration::from_secs(2);

impl WorkspaceRoot {
    /// Built by the root while it is being updated, so it is handed what it
    /// needs instead of reading the root.
    fn new(
        root: Entity<AppRoot>,
        client: crate::services::Client,
        shell: Shell,
        system: Option<SystemContext>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&root, |_, _, cx| cx.notify()).detach();
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(client.clone(), shell, cx);
            workspace.system = system;
            workspace
        });
        cx.set_global(ActiveWorkspace(workspace.downgrade()));
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        let connection = workspace.read(cx).connection.clone();
        cx.observe(&connection, |_, _, cx| cx.notify()).detach();
        let list = cx.new(|cx| SessionListScreen::new(workspace.clone(), cx));
        Self {
            root,
            workspace,
            client,
            list,
            inbox: None,
            automations: None,
            search: None,
            tab_bar: None,
            onboarding: Onboarding::Unknown,
            launch_applied: false,
        }
    }

    /// The selected tab's screen.
    fn tab_screen(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) -> AnyView {
        match tab {
            Tab::Sessions => self.list.clone().into(),
            Tab::Inbox => {
                let (workspace, client) = (self.workspace.clone(), self.client.clone());
                self.inbox
                    .get_or_insert_with(|| cx.new(|cx| InboxScreen::new(workspace, client, cx)))
                    .clone()
                    .into()
            }
            Tab::Automations => {
                let workspace = self.workspace.clone();
                self.automations
                    .get_or_insert_with(|| cx.new(|cx| AutomationsScreen::new(workspace, cx)))
                    .clone()
                    .into()
            }
            Tab::Search => {
                let workspace = self.workspace.downgrade();
                self.search
                    .get_or_insert_with(|| SearchPalette::view(workspace, window, cx))
                    .clone()
            }
        }
    }

    /// The tab bar over the bottom of the selected tab.
    fn tab_bar(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let workspace = self.workspace.downgrade();
        let (bar, _) = self.tab_bar.get_or_insert_with(|| {
            let (bar, mut taps) = TabBar::new(window);
            let workspace = workspace.clone();
            let follow = cx.spawn(async move |_, cx| {
                use futures::StreamExt;
                while let Some(index) = taps.next().await {
                    let Some(tab) = Tab::from_index(index) else {
                        continue;
                    };
                    if workspace
                        .update(cx, |workspace, cx| workspace.select_tab(tab, cx))
                        .is_err()
                    {
                        return;
                    }
                }
            });
            (bar, follow)
        });
        let badges = self.workspace.read(cx).tab_badges();
        let on_select = Rc::new(move |tab: Tab, _: &mut Window, cx: &mut App| {
            workspace
                .update(cx, |workspace, cx| workspace.select_tab(tab, cx))
                .ok();
        });
        bar.element(tab, badges, on_select, window, cx)
            .into_any_element()
    }

    /// Asks the desktop whether it is set up once it is connected; asking an
    /// unreachable one would hold the screen until the request timed out. An
    /// unanswered check is asked again.
    fn check_onboarding(&mut self, connection: HostConnection, cx: &mut Context<Self>) {
        if !matches!(self.onboarding, Onboarding::Unknown)
            || connection != HostConnection::Connected
        {
            return;
        }
        let onboarding = self.workspace.read(cx).services.onboarding.clone();
        self.onboarding = Onboarding::Checking {
            _task: cx.spawn(async move |this, cx| {
                let complete = onboarding.is_complete().await;
                if complete.is_err() {
                    cx.background_executor().timer(ONBOARDING_RETRY).await;
                }
                this.update(cx, |this, cx| {
                    match complete {
                        Ok(true) => this.onboarding = Onboarding::Complete,
                        Ok(false) => this.start_onboarding(cx),
                        Err(_) => this.onboarding = Onboarding::Unknown,
                    }
                    cx.notify();
                })
                .ok();
            }),
        };
    }

    /// `-ChroScreen onboarding-agent` opens it at the agent step.
    fn start_onboarding(&mut self, cx: &mut Context<Self>) {
        let start = (self.root.read(cx).options.screen == Some(Screen::OnboardingAgent))
            .then_some(Step::Agent);
        let this = cx.entity().downgrade();
        let workspace = self.workspace.clone();
        let flow = cx.new(|cx| {
            OnboardingFlow::new(
                workspace,
                start,
                Rc::new(move |landing, window, cx| {
                    this.update(cx, |this, cx| {
                        this.onboarding = Onboarding::Complete;
                        cx.notify();
                    })
                    .ok();
                    let workspace = this.upgrade().map(|t| t.read(cx).workspace.downgrade());
                    if let Some(workspace) = workspace {
                        store::reset(&workspace, landing.into_iter().collect(), window, cx);
                    }
                }),
                cx,
            )
        });
        self.onboarding = Onboarding::Needed(flow);
    }

    /// Opens the state a screenshot needs (`-ChroScreen`), once the list loaded.
    fn apply_launch_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.launch_applied || !self.workspace.read(cx).is_loaded() {
            return;
        }
        self.launch_applied = true;
        let options = self.root.read(cx).options.clone();
        if let Some(focus) = options.focused_session_id {
            self.workspace.update(cx, |w, cx| {
                w.focused_session_id = Some(focus);
                cx.notify();
            });
        }
        let workspace_entity = self.workspace.clone();
        let weak = self.workspace.downgrade();
        let first_project = self
            .workspace
            .read(cx)
            .projects()
            .open_projects
            .iter()
            .find(|p| !self.workspace.read(cx).is_scratch(&p.id))
            .map(|p| p.id.clone());
        // Defer outside `Navigator::render`'s draw pass so `Navigator` repaints immediately.
        window.defer(cx, move |window, cx| match options.screen {
            Some(Screen::Inbox) => {
                workspace_entity.update(cx, |w, cx| w.select_tab(Tab::Inbox, cx));
            }
            Some(Screen::Automations) => {
                workspace_entity.update(cx, |w, cx| w.select_tab(Tab::Automations, cx));
            }
            Some(Screen::Palette) => {
                workspace_entity.update(cx, |w, cx| w.select_tab(Tab::Search, cx));
            }
            Some(Screen::Home) => {
                if let Some(project_id) = first_project {
                    store::reset(&weak, vec![Route::Home { project_id }], window, cx);
                }
            }
            Some(Screen::NewSessionModel) => {
                let Some(project_id) = first_project else {
                    return;
                };
                store::reset(
                    &weak,
                    vec![Route::NewSession {
                        project_id: project_id.clone(),
                    }],
                    window,
                    cx,
                );
                let model = workspace_entity.update(cx, |w, cx| w.draft(&project_id, cx));
                let view = ModelSheet::view(model, weak, cx);
                let sheets = workspace_entity.read(cx).shell.sheets.clone();
                sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
            }
            Some(Screen::NewChat) => {
                let target = weak.clone();
                workspace_entity.update(cx, |w, cx| {
                    w.open_scratch_chat(
                        move |project_id, window, cx| {
                            store::reset(
                                &target,
                                vec![Route::NewSession { project_id }],
                                window,
                                cx,
                            )
                        },
                        window,
                        cx,
                    )
                });
            }
            Some(Screen::WorkspacePicker) => {
                let route = Route::FolderPicker(FolderPickerContext::OpenProject);
                store::reset(&weak, vec![route], window, cx);
            }
            // Settings and system screens open once the desktop connects (`open_pending_screen`).
            Some(
                Screen::List
                | Screen::OnboardingAgent
                | Screen::HostList
                | Screen::HostMenu
                | Screen::Settings
                | Screen::AgentStatus
                | Screen::Feedback
                | Screen::ReleaseNotes
                | Screen::Session
                | Screen::DockFiles
                | Screen::DockSearch
                | Screen::SourceControl
                | Screen::Diff
                | Screen::File
                | Screen::Gallery
                | Screen::Skills,
            )
            | None => {}
        });
    }

    /// Tells the root which colour is above this screen: the Inbox's
    /// grouped grey, or the page background of the other tabs, onboarding and
    /// the first-launch page.
    fn report_edge(&self, shows_tabs: bool, cx: &mut Context<Self>) {
        let p = cx.palette();
        let workspace = self.workspace.read(cx);
        let has_project = !(workspace.is_loaded() && workspace.projects().open_projects.is_empty());
        let edge = match workspace.tab() {
            Tab::Sessions if shows_tabs && has_project => p.bg,
            Tab::Inbox if shows_tabs && has_project => crate::ui::elevation::grouped_page(cx),
            _ => p.bg,
        };
        if self.root.read(cx).left_panel_edge != Some(edge) {
            let root = self.root.clone();
            cx.defer(move |cx| {
                root.update(cx, |root, cx| {
                    root.left_panel_edge = Some(edge);
                    cx.notify();
                })
            });
        }
    }

    /// The active desktop as its Can't reach page names it, and the ways on.
    fn unreachable(&self, host: &HostRecord, cx: &mut Context<Self>) -> Unreachable {
        // The stored row learns the machine's name on connecting.
        let hosts = self.root.read(cx).links.hosts();
        let host = hosts.iter().find(|h| h.id == host.id).unwrap_or(host);
        let connection = self.workspace.read(cx).connection.clone();
        let (retried, toggled) = (connection.clone(), connection.clone());
        let root = self.root.downgrade();
        Unreachable {
            name: host.display_name().to_owned(),
            address: format!("{}:{}", host.endpoint.host, host.endpoint.port),
            details: connection.read(cx).details().cloned(),
            on_retry: Box::new(move |_, _, cx| {
                retried.update(cx, |connection, cx| connection.retry(cx))
            }),
            on_desktops: Box::new(move |_, _, cx| {
                root.update(cx, |root, cx| root.activate(None, cx)).ok();
            }),
            on_details: Box::new(move |_, _, cx| {
                toggled.update(cx, |connection, cx| connection.toggle_details(cx))
            }),
        }
    }

    /// routes/index.tsx with no workspace open.
    fn first_launch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let workspace = self.workspace.downgrade();
        div()
            .line_height(gpui::relative(crate::ui::menu::NATURAL_LINE_HEIGHT))
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(28.))
            .bg(p.bg)
            .child(crate::ui::glyphs::chro_symbol(48., p.fg))
            .child(
                div()
                    .pt(px(14.))
                    .text_style(TextStyle::new(16.).weight(500.))
                    .text_color(p.fg)
                    .child("Open a workspace"),
            )
            .child(
                div()
                    .pt(px(6.))
                    .text_style(TextStyle::new(14.))
                    .text_color(p.t300)
                    .child("Choose a folder to start working in Chro."),
            )
            .child(
                div().pt(px(22.)).w_full().child(
                    BigButton::new("first-launch-open", "Open folder")
                        .icon("folder-open")
                        .on_click(move |_, window, cx| {
                            let route = Route::FolderPicker(FolderPickerContext::OpenProject);
                            store::push(&workspace, route, window, cx);
                        }),
                ),
            )
    }
}

impl Render for WorkspaceRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let (record, connection, navigator) = {
            let root = self.root.read(cx);
            let Some(active) = root.links.active() else {
                return div();
            };
            (
                active.record.clone(),
                self.workspace.read(cx).connection.read(cx).shown(),
                root.navigator.as_ref().map(Entity::downgrade),
            )
        };
        if let Some(navigator) = navigator {
            self.workspace.update(cx, |w, _| w.set_navigator(navigator));
        }
        self.check_onboarding(connection, cx);
        let refused = connection.is_refused();
        let unreachable = connection == HostConnection::Unreachable;
        let set_up = matches!(self.onboarding, Onboarding::Complete);
        let is_loaded = self.workspace.read(cx).is_loaded();
        // A refusal shows over the workspace, which it keeps read-only.
        let shows_tabs = refused || (set_up && is_loaded && !unreachable);
        self.report_edge(shows_tabs, cx);
        // Pages without the tab bar end above the home indicator and the keyboard.
        let bottom = window.insets().effective().bottom;
        let page = |content: AnyElement| div().size_full().pb(bottom).child(content);
        let mut bar = None;
        let body = match &self.onboarding {
            _ if unreachable => {
                let tab = self.workspace.read(cx).tab();
                bar = Some(self.tab_bar(tab, window, cx));
                let desktop = self.unreachable(&record, cx);
                div()
                    .size_full()
                    .child(unreachable_page(tab, desktop, window, cx))
            }
            Onboarding::Needed(flow) if !refused => page(flow.clone().into_any_element()),
            _ if !shows_tabs => {
                let tab = self.workspace.read(cx).tab();
                bar = Some(self.tab_bar(tab, window, cx));
                div().size_full().child(connecting_page(tab, window, cx))
            }
            _ => {
                self.apply_launch_screen(window, cx);
                let (tab, no_project) = {
                    let workspace = self.workspace.read(cx);
                    (
                        workspace.tab(),
                        workspace.is_loaded() && workspace.projects().open_projects.is_empty(),
                    )
                };
                if no_project {
                    page(self.first_launch(cx).into_any_element()).bg(p.bg)
                } else {
                    // A desktop that refuses the phone leaves nothing to switch to.
                    if !refused {
                        bar = Some(self.tab_bar(tab, window, cx));
                    }
                    div().size_full().child(self.tab_screen(tab, window, cx))
                }
            }
        };
        div()
            .relative()
            .size_full()
            .child(body)
            .children(bar)
            .when(refused, |screen| {
                screen
                    // The workspace stays visible but takes no touches.
                    .child(div().id("refused-shield").absolute().inset_0().occlude())
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .pt(px(4.))
                            .child(refused_banner(
                                &record,
                                connection,
                                self.root.downgrade(),
                                cx,
                            )),
                    )
            })
    }
}

/// The desktop answered and will not talk to this phone: why, and the ways out.
fn refused_banner(
    host: &HostRecord,
    connection: HostConnection,
    root: WeakEntity<AppRoot>,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette().clone();
    let message = match connection {
        HostConnection::Incompatible => {
            "This app and the desktop's chro are not compatible. Update both.".to_owned()
        }
        _ => format!(
            "{} no longer accepts this phone. Pair it again from Settings → Mobile.",
            host.name
        ),
    };
    let id = host.id.clone();
    let (retry, pair, remove) = (root.clone(), root.clone(), root);
    div()
        .mx(px(12.))
        .mt(px(4.))
        .p(px(12.))
        .rounded(px(8.))
        .border_1()
        .border_color(p.border)
        .bg(p.bg90)
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(label(TextStyle::new(14.).line_height(1.45), p.fg, message))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    BigButton::new("banner-retry", "Retry").on_click(move |_, _, cx| {
                        retry.update(cx, |root, cx| root.reconnect(cx)).ok();
                    }),
                )
                .child(
                    BigButton::new("banner-pair", "Pair again")
                        .outline()
                        .on_click(move |_, _, cx| {
                            pair.update(cx, |root, cx| {
                                root.activate(None, cx);
                                root.adding_host = true;
                                cx.notify();
                            })
                            .ok();
                        }),
                )
                .child(
                    BigButton::new("banner-remove", "Remove from this phone")
                        .outline()
                        .on_click(move |_, _, cx| {
                            remove.update(cx, |root, cx| root.remove(&id, cx)).ok();
                        }),
                ),
        )
}

/// A desktop's menu: connect, or forget it on this phone after a confirmation
/// (the desktop keeps the device until it is revoked there).
struct HostMenu {
    host: HostRecord,
    root: WeakEntity<AppRoot>,
    sheets: Entity<Sheets>,
    confirming: bool,
}

impl Render for HostMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let close = {
            let sheets = self.sheets.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
            }
        };
        let id = self.host.id.clone();
        let (root, sheets) = (self.root.clone(), self.sheets.clone());
        if self.confirming {
            return div()
                .flex()
                .flex_col()
                .child(sheet_header(
                    format!("Forget {} on this phone?", self.host.name),
                    close,
                    cx,
                ))
                .child(
                    div()
                        .px(px(16.))
                        .pb(px(12.))
                        .text_style(TextStyle::new(14.).line_height(1.5))
                        .text_color(p.t300)
                        .child("The desktop keeps the device until you revoke it in Settings → Mobile."),
                )
                .child(
                    div().px(px(16.)).child(
                        BigButton::new("host-remove-confirm", "Remove")
                            .destructive()
                            .on_click(move |_, _, cx| {
                                root.update(cx, |root, cx| root.remove(&id, cx)).ok();
                                sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
                            }),
                    ),
                );
        }
        let connect_id = id.clone();
        div()
            .flex()
            .flex_col()
            .child(sheet_header(self.host.name.clone(), close, cx))
            .child(sheet_menu([
                MenuItem::new("host-connect", "Connect")
                    .icon("link")
                    .on_click(move |_, _, cx| {
                        root.update(cx, |root, cx| root.activate(Some(connect_id.clone()), cx))
                            .ok();
                        sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
                    })
                    .into_any_element(),
                MenuItem::new("host-remove", "Remove from this phone")
                    .icon("trash-2")
                    .destructive()
                    .on_click(cx.listener(|menu, _, _, cx| {
                        menu.confirming = true;
                        cx.notify();
                    }))
                    .into_any_element(),
            ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::camera::FixedCamera;
    use crate::store::{MemoryDefaults, MemoryTokenStore};
    use futures::future::LocalBoxFuture;
    use gpui::{TestAppContext, VisualTestContext};
    use mobile_link::client::{LinkTiming, WebSocketConnector};
    use std::cell::Cell;
    use std::sync::Arc;

    /// A camera the system grants once asked.
    struct GrantingCamera(Rc<Cell<CameraPermission>>);

    impl CameraAccess for GrantingCamera {
        fn permission(&self) -> CameraPermission {
            self.0.get()
        }

        fn request(&self) -> LocalBoxFuture<'static, CameraPermission> {
            self.0.set(CameraPermission::Granted);
            Box::pin(async { CameraPermission::Granted })
        }
    }

    fn screen(
        camera: Rc<dyn CameraAccess>,
        cx: &mut TestAppContext,
    ) -> (Entity<PairingScreen>, &mut VisualTestContext) {
        cx.update(|cx| {
            crate::theme::Theme::install_for_tests(cx);
            fluid_ui::init(fluid_ui::Appearance::Light, false, cx);
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let defaults = Arc::new(MemoryDefaults::default());
        let links = HostLinks::new(
            Arc::new(crate::store::HostStore::new(defaults.clone())),
            Arc::new(MemoryTokenStore::default()),
            defaults,
            Arc::new(WebSocketConnector),
            LinkTiming::default(),
            runtime.handle().clone(),
        );
        // The runtime outlives the test's pairing attempts.
        std::mem::forget(runtime);
        cx.add_window_view(|window, cx| {
            PairingScreen::new(
                links.pairing(),
                camera,
                true,
                None,
                Box::new(|_, _, _| {}),
                Box::new(|_, _| {}),
                window,
                cx,
            )
        })
    }

    #[test]
    fn the_code_field_is_the_screen_without_a_camera_or_after_a_pasted_code_failed() {
        use CameraPermission::*;
        assert!(PairingPhase::Scanning.shows_code_field(Unavailable));
        assert!(!PairingPhase::Scanning.shows_code_field(Granted));
        assert!(!PairingPhase::Scanning.shows_code_field(Denied));
        assert!(PairingPhase::Pasting.shows_code_field(Granted));
        let pasted = PairingPhase::Failed(PairingError::InvalidPastedCode, PairingSource::Paste);
        assert!(pasted.shows_code_field(Granted));
        assert_eq!(
            pasted.paste_failure(),
            Some(&PairingError::InvalidPastedCode)
        );
        let scanned = PairingPhase::Failed(PairingError::DownloadCode, PairingSource::Camera);
        assert!(!scanned.shows_code_field(Granted));
        assert_eq!(scanned.paste_failure(), None);
        assert!(!PairingPhase::Connecting(PairingSource::Paste).shows_code_field(Unavailable));
    }

    #[gpui::test]
    fn continue_asks_for_the_camera_and_then_scans(cx: &mut TestAppContext) {
        let camera = Rc::new(Cell::new(CameraPermission::Undetermined));
        let (screen, cx) = screen(Rc::new(GrantingCamera(camera.clone())), cx);
        screen.read_with(cx, |screen, _| {
            assert_eq!(screen.phase(), &PairingPhase::Scanning);
            assert_eq!(screen.camera_state(), CameraPermission::Undetermined);
        });
        // What Continue does.
        screen.update(cx, |screen, cx| screen.request_camera(cx));
        cx.run_until_parked();
        screen.read_with(cx, |screen, _| {
            assert_eq!(screen.camera_state(), CameraPermission::Granted);
            assert!(screen.scanner.is_some(), "the viewfinder opened");
        });
    }

    #[gpui::test]
    fn a_scanned_download_code_fails_and_try_again_scans_again(cx: &mut TestAppContext) {
        let (screen, cx) = screen(Rc::new(FixedCamera(CameraPermission::Granted)), cx);
        screen.update_in(cx, |screen, window, cx| {
            screen.pair(
                "https://chro.app/download".into(),
                PairingSource::Camera,
                window,
                cx,
            )
        });
        cx.run_until_parked();
        screen.read_with(cx, |screen, _| {
            assert_eq!(
                screen.phase(),
                &PairingPhase::Failed(PairingError::DownloadCode, PairingSource::Camera)
            );
        });
        screen.update_in(cx, |screen, window, cx| screen.retry(window, cx));
        screen.read_with(cx, |screen, _| {
            assert_eq!(screen.phase(), &PairingPhase::Scanning)
        });
    }

    #[gpui::test]
    fn a_pasted_code_that_failed_stays_in_its_field_until_edited(cx: &mut TestAppContext) {
        let (screen, cx) = screen(Rc::new(FixedCamera(CameraPermission::Denied)), cx);
        screen.read_with(cx, |screen, _| {
            assert_eq!(screen.phase(), &PairingPhase::Scanning)
        });
        screen.update_in(cx, |screen, window, cx| {
            screen.paste(window, cx);
            screen
                .input
                .update(cx, |input, cx| input.set_content("not a code", cx));
            screen.pair_field(window, cx);
        });
        cx.run_until_parked();
        screen.read_with(cx, |screen, _| {
            assert_eq!(
                screen.phase(),
                &PairingPhase::Failed(PairingError::InvalidPastedCode, PairingSource::Paste)
            );
            assert!(screen.shows_code_field());
        });
        screen.update(cx, |screen, cx| {
            screen
                .input
                .update(cx, |input, cx| input.set_content("not a code!", cx))
        });
        cx.run_until_parked();
        screen.read_with(cx, |screen, _| {
            assert_eq!(screen.phase(), &PairingPhase::Pasting)
        });
    }

    /// The app with no desktop paired yet.
    fn unpaired_app(
        camera: CameraPermission,
        cx: &mut TestAppContext,
    ) -> (Entity<AppRoot>, &mut VisualTestContext) {
        cx.update(|cx| {
            crate::theme::Theme::install_for_tests(cx);
            fluid_ui::init(fluid_ui::Appearance::Light, false, cx);
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let defaults = Arc::new(MemoryDefaults::default());
        let links = HostLinks::new(
            Arc::new(crate::store::HostStore::new(defaults.clone())),
            Arc::new(MemoryTokenStore::default()),
            defaults,
            Arc::new(WebSocketConnector),
            LinkTiming::default(),
            runtime.handle().clone(),
        );
        std::mem::forget(runtime);
        let options = LaunchOptions {
            camera: Some(camera),
            ..LaunchOptions::default()
        };
        let (root, cx) = cx.add_window_view(|window, cx| AppRoot::new(links, options, window, cx));
        cx.run_until_parked();
        (root, cx)
    }

    #[gpui::test]
    fn before_pairing_the_privacy_policy_is_on_screen_and_opens(cx: &mut TestAppContext) {
        use crate::screens::system::PRIVACY_POLICY_URL;
        assert_eq!(PRIVACY_POLICY_URL, "https://chro-ai.com/privacy");
        for camera in [
            CameraPermission::Undetermined,
            CameraPermission::Denied,
            CameraPermission::Unavailable,
        ] {
            let (root, cx) = unpaired_app(camera, cx);
            root.read_with(cx, |root, _| assert_eq!(root.phase(), Phase::Pairing));
            let link = cx
                .debug_bounds("privacy-policy")
                .unwrap_or_else(|| panic!("no privacy policy link with the camera {camera:?}"));
            cx.simulate_click(link.center(), gpui::Modifiers::none());
            assert_eq!(cx.opened_url().as_deref(), Some(PRIVACY_POLICY_URL));
        }
    }

    #[gpui::test]
    fn the_privacy_policy_stays_while_a_pasted_code_fails(cx: &mut TestAppContext) {
        let (screen, cx) = screen(Rc::new(FixedCamera(CameraPermission::Denied)), cx);
        screen.update_in(cx, |screen, window, cx| {
            screen.paste(window, cx);
            screen
                .input
                .update(cx, |input, cx| input.set_content("not a code", cx));
            screen.pair_field(window, cx);
        });
        cx.run_until_parked();
        screen.read_with(cx, |screen, _| {
            assert!(matches!(screen.phase(), PairingPhase::Failed(..)))
        });
        assert!(cx.debug_bounds("privacy-policy").is_some());
    }

    #[gpui::test]
    fn without_a_camera_the_code_field_is_the_screen(cx: &mut TestAppContext) {
        let (screen, cx) = screen(Rc::new(FixedCamera(CameraPermission::Unavailable)), cx);
        screen.read_with(cx, |screen, _| {
            assert!(screen.shows_code_field());
            assert!(screen.scanner.is_none());
        });
    }

    /// The app with one paired desktop, `desk`, launched just now.
    fn paired_app<'a>(
        desk: &mobile_link::client::testing::FakeDesk,
        runtime: &tokio::runtime::Runtime,
        cx: &'a mut TestAppContext,
    ) -> (Entity<AppRoot>, &'a mut VisualTestContext) {
        use crate::store::{Defaults, TokenStore};
        use base64::{engine::general_purpose::STANDARD, Engine};
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::theme::Theme::install_for_tests(cx);
            fluid_ui::init(fluid_ui::Appearance::Light, true, cx);
        });
        let defaults = Arc::new(MemoryDefaults::default());
        let hosts = Arc::new(crate::store::HostStore::new(defaults.clone()));
        hosts.upsert(HostRecord {
            id: "desk".into(),
            name: "Host 1".into(),
            endpoint: desk.offer().endpoint.clone(),
            public_key_b64: STANDARD.encode(desk.public_key()),
            last_connected: None,
            machine_name: Some("Studio".into()),
        });
        let tokens = Arc::new(MemoryTokenStore::default());
        tokens
            .set_token(&desk.offer().device_token, "desk")
            .expect("the token is kept");
        defaults.set_string(crate::services::pairing::ACTIVE_HOST_KEY, Some("desk"));
        let links = HostLinks::new(
            hosts,
            tokens,
            defaults,
            Arc::new(desk.clone()),
            LinkTiming::default(),
            runtime.handle().clone(),
        );
        cx.add_window_view(|window, cx| AppRoot::new(links, LaunchOptions::default(), window, cx))
    }

    #[gpui::test]
    fn a_launch_shows_the_mark_then_the_outline_and_says_unreachable_only_after_the_grace(
        cx: &mut TestAppContext,
    ) {
        use crate::services::connection::{BLIP, GRACE};
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        let _entered = runtime.enter();
        let desk = mobile_link::client::testing::FakeDesk::new();
        desk.refuse_next(usize::MAX);
        let (root, cx) = paired_app(&desk, &runtime, cx);
        let on_screen = |cx: &mut VisualTestContext| {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            [
                "launch-mark",
                "connecting-label",
                "placeholder-rows",
                "unreachable",
                "unreachable-attempt",
            ]
            .into_iter()
            .filter(|name| cx.debug_bounds(name).is_some())
            .collect::<Vec<_>>()
        };
        root.read_with(cx, |root, _| assert_eq!(root.phase(), Phase::Workspace));
        assert_eq!(on_screen(cx), ["launch-mark"]);

        cx.executor().advance_clock(BLIP);
        assert_eq!(on_screen(cx), ["connecting-label", "placeholder-rows"]);

        cx.executor().advance_clock(GRACE);
        assert_eq!(on_screen(cx), ["connecting-label", "unreachable"]);

        let tap = |name: &'static str, cx: &mut VisualTestContext| {
            let bounds = cx.debug_bounds(name).expect("it is on screen");
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        };
        tap("unreachable-details", cx);
        assert_eq!(
            on_screen(cx),
            ["connecting-label", "unreachable", "unreachable-attempt"]
        );
        tap("unreachable-details", cx);
        assert_eq!(on_screen(cx), ["connecting-label", "unreachable"]);

        // The desktop is back: the next try connects and the page leaves by itself.
        desk.refuse_next(0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while on_screen(cx).contains(&"unreachable") {
            assert!(std::time::Instant::now() < deadline, "never reconnected");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        root.read_with(cx, |root, cx| {
            assert_eq!(root.shown_connection(cx), Some(HostConnection::Connected))
        });
    }

    #[gpui::test]
    fn the_unreachable_page_leads_to_the_desktops(cx: &mut TestAppContext) {
        use crate::services::connection::GRACE;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        let _entered = runtime.enter();
        let desk = mobile_link::client::testing::FakeDesk::new();
        desk.refuse_next(usize::MAX);
        let (root, cx) = paired_app(&desk, &runtime, cx);
        cx.executor().advance_clock(GRACE);
        cx.run_until_parked();
        let retry = cx.debug_bounds("unreachable-retry").expect("Try again");
        cx.simulate_click(retry.center(), gpui::Modifiers::none());
        root.read_with(cx, |root, cx| {
            assert_eq!(root.shown_connection(cx), Some(HostConnection::Connecting))
        });
        cx.executor().advance_clock(GRACE);
        cx.run_until_parked();
        let desktops = cx.debug_bounds("unreachable-desktops").expect("Desktops");
        cx.simulate_click(desktops.center(), gpui::Modifiers::none());
        root.read_with(cx, |root, _| assert_eq!(root.phase(), Phase::HostList));
    }
}
