//! System-tray (menu bar) integration: the icon with its running badge, and
//! the menu that is the way back to running sessions once every window is
//! closed: the running sessions, New Chat, Open Chro, Settings and Stop All
//! and Quit. The icon shows only while Settings › 一般 › メニューバーに表示 is
//! on.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use anyhow::{Context as _, Result};
use once_cell::sync::Lazy;
use tiny_skia::{Pixmap, Transform};
use tray_icon::{
    menu::{
        accelerator::{Accelerator, Code, Modifiers},
        CheckMenuItem, Menu, MenuItem, PredefinedMenuItem,
    },
    Icon, TrayIcon, TrayIconBuilder, TrayIconEvent,
};
use ui_core::i18n::{Locale, TranslationKey as T};
use usvg::{fontdb, Tree};

const TRAY_ID: &str = "chro-tray";
const STOP_ALL_ID: &str = "chro-tray-stop";
const NEW_CHAT_ID: &str = "chro-tray-new-chat";
const OPEN_ID: &str = "chro-tray-open";
const SETTINGS_ID: &str = "chro-tray-settings";
const SESSION_PREFIX: &str = "chro-tray-session:";
const WINDOW_PREFIX: &str = "chro-tray-window:";
/// Sessions the menu names before it counts the rest.
const SESSION_ROWS: usize = 8;
const CANVAS_SIZE: u32 = 36;
const OUTPUT_SIZE: u32 = 18;
const BADGE_DIAMETER: f32 = 18.0;
const BADGE_CENTER_OFFSET: f32 = 4.0;

const BASE_ICON_DARWIN: &str = include_str!("../assets/tray-template.png.b64");
const BASE_ICON_OTHER: &str = include_str!("../assets/tray.png.b64");

static FONT_DB: Lazy<std::sync::Arc<fontdb::Database>> = Lazy::new(|| {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    std::sync::Arc::new(db)
});

thread_local! {
    /// Rendered badges by what they show. Rendering reopens system font
    /// files, and the tray refreshes on every feed update.
    static RENDERED: RefCell<HashMap<Option<Badge>, Rc<Vec<u8>>>> =
        RefCell::new(HashMap::new());
    #[cfg(debug_assertions)]
    static E2E_ACTIONS: RefCell<Vec<TrayAction>> = const { RefCell::new(Vec::new()) };
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum TrayStatus {
    #[default]
    Connected,
    Waiting,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayWindow {
    pub id: String,
    pub label: String,
    pub focused: bool,
}

/// A running session the menu lists: `label` is its title and how long it
/// has run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraySession {
    pub task_id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraySnapshot {
    pub running_turns: usize,
    pub task_count: u32,
    pub status: TrayStatus,
    pub windows: Vec<TrayWindow>,
    pub sessions: Vec<TraySession>,
    /// Settings › 一般 › メニューバーに表示.
    pub visible: bool,
    pub locale: Locale,
}

impl TraySnapshot {
    #[cfg(test)]
    pub fn single(label: impl Into<String>, status: TrayStatus, task_count: u32) -> Self {
        Self {
            running_turns: 0,
            task_count,
            status,
            windows: vec![TrayWindow {
                id: "primary".into(),
                label: label.into(),
                focused: true,
            }],
            sessions: Vec::new(),
            visible: true,
            locale: Locale::En,
        }
    }

    /// The menu's items changed, not only the icon.
    fn menu_differs(&self, other: &Self) -> bool {
        self.windows != other.windows
            || self.running_turns != other.running_turns
            || self.sessions != other.sessions
            || self.locale != other.locale
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    TrayClick,
    FocusWindow(String),
    OpenSession(String),
    NewChat,
    OpenChro,
    OpenSettings,
    StopAll,
    /// Quit as ⌘Q does; injected by packaged-app regressions only.
    #[cfg(debug_assertions)]
    Exit,
}

struct TrayManager {
    icon: TrayIcon,
    snapshot: TraySnapshot,
}

impl TrayManager {
    fn new(snapshot: TraySnapshot) -> Result<Self> {
        let icon = icon_for(&snapshot)?;
        let menu = build_menu(&snapshot)?;
        let tray = TrayIconBuilder::new()
            .with_id(TRAY_ID)
            .with_icon(icon)
            .with_icon_as_template(cfg!(target_os = "macos"))
            .with_tooltip(tooltip_for(&snapshot))
            .with_menu(Box::new(menu))
            .build()
            .context("create native tray icon")?;
        if !snapshot.visible {
            tray.set_visible(false)?;
        }
        Ok(Self {
            icon: tray,
            snapshot,
        })
    }

    fn apply(&mut self, snapshot: TraySnapshot) -> Result<()> {
        if self.snapshot == snapshot {
            return Ok(());
        }
        if self.snapshot.task_count != snapshot.task_count
            || self.snapshot.status != snapshot.status
        {
            self.icon.set_icon(Some(icon_for(&snapshot)?))?;
        }
        if self.snapshot.task_count != snapshot.task_count
            || self.snapshot.locale != snapshot.locale
        {
            self.icon.set_tooltip(Some(tooltip_for(&snapshot)))?;
        }
        if self.snapshot.menu_differs(&snapshot) {
            self.icon.set_menu(Some(Box::new(build_menu(&snapshot)?)));
        }
        if self.snapshot.visible != snapshot.visible {
            self.icon.set_visible(snapshot.visible)?;
        }
        self.snapshot = snapshot;
        Ok(())
    }
}

/// Creates the tray icon. Its clicks and menu selections arrive through the
/// process-wide receivers drained by [`drain_actions`] on every platform.
pub fn install(snapshot: TraySnapshot) -> Result<()> {
    host::install(snapshot)
}

pub fn update(snapshot: TraySnapshot) -> Result<()> {
    host::update(snapshot)
}

/// AppKit and Win32 tray icons live on the UI thread.
#[cfg(not(target_os = "linux"))]
mod host {
    use super::*;

    thread_local! {
        static TRAY: RefCell<Option<TrayManager>> = const { RefCell::new(None) };
    }

    pub fn install(snapshot: TraySnapshot) -> Result<()> {
        let manager = TrayManager::new(snapshot)?;
        TRAY.with(|slot| *slot.borrow_mut() = Some(manager));
        Ok(())
    }

    pub fn update(snapshot: TraySnapshot) -> Result<()> {
        TRAY.with(|slot| match slot.borrow_mut().as_mut() {
            Some(manager) => manager.apply(snapshot),
            None => Ok(()),
        })
    }
}

/// The Linux tray is a GTK status icon: it must be created, updated and
/// serviced on a thread that initialised GTK and runs its main loop. GPUI
/// does not run GTK, so the tray gets a thread of its own; the UI thread
/// sends it snapshots, and only the latest one matters.
#[cfg(target_os = "linux")]
mod host {
    use super::*;
    use std::sync::mpsc::{self, Sender, TryRecvError};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    static UPDATES: OnceLock<Mutex<Sender<TraySnapshot>>> = OnceLock::new();

    pub fn install(snapshot: TraySnapshot) -> Result<()> {
        let (ready_sender, ready) = mpsc::channel::<Result<()>>();
        let (updates, receiver) = mpsc::channel::<TraySnapshot>();
        std::thread::Builder::new()
            .name("chro-tray".into())
            .spawn(move || {
                if let Err(error) = gtk::init() {
                    let _ = ready_sender.send(Err(anyhow::anyhow!("initialise GTK: {error}")));
                    return;
                }
                let mut manager = match TrayManager::new(snapshot) {
                    Ok(manager) => manager,
                    Err(error) => {
                        let _ = ready_sender.send(Err(error));
                        return;
                    }
                };
                let _ = ready_sender.send(Ok(()));
                gtk::glib::timeout_add_local(Duration::from_millis(100), move || {
                    let mut latest = None;
                    loop {
                        match receiver.try_recv() {
                            Ok(snapshot) => latest = Some(snapshot),
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                gtk::main_quit();
                                return gtk::glib::ControlFlow::Break;
                            }
                        }
                    }
                    if let Some(snapshot) = latest {
                        if let Err(error) = manager.apply(snapshot) {
                            tracing::warn!(%error, "failed to update system tray");
                        }
                    }
                    gtk::glib::ControlFlow::Continue
                });
                gtk::main();
            })
            .context("start the tray thread")?;
        ready.recv().context("the tray thread exited")??;
        let _ = UPDATES.set(Mutex::new(updates));
        Ok(())
    }

    pub fn update(snapshot: TraySnapshot) -> Result<()> {
        if let Some(updates) = UPDATES.get() {
            if let Ok(updates) = updates.lock() {
                let _ = updates.send(snapshot);
            }
        }
        Ok(())
    }
}

pub fn drain_actions() -> Vec<TrayAction> {
    let mut actions = Vec::new();
    for event in TrayIconEvent::receiver().try_iter() {
        // The pinned Tauri handler accepts every Click variant. In
        // particular, it does not hard-code a primary label; the window pool
        // decides whether the sole window can be focused or a multi-window
        // menu must remain open for explicit selection.
        if matches!(event, TrayIconEvent::Click { .. }) {
            actions.push(TrayAction::TrayClick);
        }
    }
    actions.extend(
        tray_icon::menu::MenuEvent::receiver()
            .try_iter()
            .filter_map(|event| action_for_menu_id(event.id().0.as_str())),
    );
    #[cfg(debug_assertions)]
    E2E_ACTIONS.with(|pending| actions.append(&mut pending.borrow_mut()));
    actions
}

/// Debug-only native-loop injection used by packaged-app regressions. Going
/// through the same queue as AppKit events proves the process-level poller is
/// still alive after every shell entity has been dropped.
#[cfg(debug_assertions)]
pub fn enqueue_e2e_action(action: TrayAction) {
    E2E_ACTIONS.with(|pending| pending.borrow_mut().push(action));
}

/// Process-native tray delivery. This is intentionally owned by the GPUI App
/// rather than a shell entity so Exit still works after the last window has
/// been closed.
pub fn apply_actions(cx: &mut gpui::App) -> bool {
    let mut reopen = false;
    for action in drain_actions() {
        match action {
            TrayAction::TrayClick => {
                if !crate::windowing::focus_from_tray(cx) && cx.windows().is_empty() {
                    reopen = true;
                }
            }
            TrayAction::FocusWindow(id) => {
                if !crate::windowing::focus_window(&id, cx) {
                    crate::windowing::unregister(&id, cx);
                    crate::windowing::refresh_native_tray();
                }
            }
            TrayAction::OpenSession(task_id) => {
                crate::windowing::open_session_from_menu_bar(&task_id, cx)
            }
            TrayAction::NewChat => crate::windowing::new_chat_from_menu_bar(cx),
            TrayAction::OpenChro => {
                if !crate::windowing::focus_first_window(cx) {
                    reopen = true;
                }
            }
            TrayAction::OpenSettings => crate::windowing::open_settings_from_menu_bar(cx),
            TrayAction::StopAll => crate::windowing::quit_with_backend(cx),
            #[cfg(debug_assertions)]
            TrayAction::Exit => {
                #[cfg(debug_assertions)]
                if let Some(path) =
                    std::env::var_os("CHRO_E2E_TRAY_ACTION_REPORT").map(std::path::PathBuf::from)
                {
                    if let Err(error) =
                        crate::host::perf_reports::write_atomic_report(&path, "exit\n")
                    {
                        tracing::warn!(%error, path = %path.display(), "tray E2E report failed");
                    }
                }
                crate::windowing::quit_application(cx);
            }
        }
    }
    reopen
}

fn action_for_menu_id(id: &str) -> Option<TrayAction> {
    match id {
        STOP_ALL_ID => Some(TrayAction::StopAll),
        NEW_CHAT_ID => Some(TrayAction::NewChat),
        OPEN_ID => Some(TrayAction::OpenChro),
        SETTINGS_ID => Some(TrayAction::OpenSettings),
        _ => id
            .strip_prefix(SESSION_PREFIX)
            .map(|task| TrayAction::OpenSession(task.to_owned()))
            .or_else(|| {
                id.strip_prefix(WINDOW_PREFIX)
                    .map(|id| TrayAction::FocusWindow(id.to_owned()))
            }),
    }
}

/// The key equivalent a macOS menu shows beside an item; other platforms
/// show none, as their tray menus have no shortcuts.
fn shortcut(modifiers: Modifiers, key: Code) -> Option<Accelerator> {
    cfg!(target_os = "macos").then(|| Accelerator::new(Some(modifiers), key))
}

/// The menu's rows, before they become native items.
#[derive(Debug, PartialEq, Eq)]
enum MenuRow {
    /// A line of information; it does nothing when chosen.
    Note(String),
    Action {
        id: String,
        label: String,
        shortcut: Option<(Modifiers, Code)>,
    },
    Window(TrayWindow),
    Separator,
}

fn menu_rows(snapshot: &TraySnapshot) -> Vec<MenuRow> {
    let locale = snapshot.locale;
    let action = |id: &str, label: String, shortcut| MenuRow::Action {
        id: id.to_owned(),
        label,
        shortcut,
    };
    let running = snapshot.running_turns.max(snapshot.sessions.len());
    let mut rows = vec![MenuRow::Note(if running == 0 {
        locale.original_text(T::MenuBarIdle).to_owned()
    } else {
        locale
            .original_text(T::MenuBarRunning)
            .replace("{count}", &running.to_string())
    })];
    rows.extend(snapshot.sessions.iter().take(SESSION_ROWS).map(|session| {
        action(
            &format!("{SESSION_PREFIX}{}", session.task_id),
            session.label.clone(),
            None,
        )
    }));
    let more = snapshot.sessions.len().saturating_sub(SESSION_ROWS);
    if more > 0 {
        rows.push(MenuRow::Note(
            locale
                .original_text(T::BackendQuitMore)
                .replace("{count}", &more.to_string()),
        ));
    }
    rows.push(MenuRow::Separator);
    rows.push(action(
        NEW_CHAT_ID,
        locale.original_text(T::NewChat).to_owned(),
        Some((Modifiers::SUPER, Code::KeyN)),
    ));
    rows.push(action(
        OPEN_ID,
        locale.original_text(T::MenuBarOpen).to_owned(),
        None,
    ));
    // With several windows, each can be brought forward on its own.
    if snapshot.windows.len() > 1 {
        rows.extend(snapshot.windows.iter().cloned().map(MenuRow::Window));
    }
    rows.push(MenuRow::Separator);
    rows.push(action(
        SETTINGS_ID,
        locale.original_text(T::MenuBarSettings).to_owned(),
        Some((Modifiers::SUPER, Code::Comma)),
    ));
    rows.push(action(
        STOP_ALL_ID,
        locale.original_text(T::BackendQuitStopAll).to_owned(),
        Some((Modifiers::SUPER | Modifiers::ALT, Code::KeyQ)),
    ));
    rows
}

fn build_menu(snapshot: &TraySnapshot) -> Result<Menu> {
    let menu = Menu::new();
    for row in menu_rows(snapshot) {
        match row {
            MenuRow::Note(text) => menu.append(&MenuItem::new(text, false, None))?,
            MenuRow::Action {
                id,
                label,
                shortcut: keys,
            } => menu.append(&MenuItem::with_id(
                id,
                label,
                true,
                keys.and_then(|(modifiers, key)| shortcut(modifiers, key)),
            ))?,
            MenuRow::Window(window) => menu.append(&CheckMenuItem::with_id(
                format!("{WINDOW_PREFIX}{}", window.id),
                &window.label,
                true,
                window.focused,
                None,
            ))?,
            MenuRow::Separator => menu.append(&PredefinedMenuItem::separator())?,
        }
    }
    Ok(menu)
}

fn tooltip_for(snapshot: &TraySnapshot) -> String {
    match (snapshot.locale, snapshot.task_count) {
        (Locale::Ja, 0) => "実行中のタスクはありません".into(),
        (Locale::Ja, count) => format!("タスクを {} 件実行中", count),
        (Locale::En, 0) => "No running tasks".into(),
        (Locale::En, 1) => "1 running task".into(),
        (Locale::En, count) => format!("{count} running tasks"),
    }
}

fn icon_for(snapshot: &TraySnapshot) -> Result<Icon> {
    let rgba = tray_image(snapshot)?;
    Icon::from_rgba(rgba.as_ref().clone(), OUTPUT_SIZE, OUTPUT_SIZE)
        .context("create native tray image")
}

/// What the icon's badge shows: its color and its label.
type Badge = (TrayStatus, String);

/// The icon for `snapshot`, rendered once per distinct badge.
fn tray_image(snapshot: &TraySnapshot) -> Result<Rc<Vec<u8>>> {
    let badge =
        (snapshot.task_count > 0).then(|| (snapshot.status, badge_label(snapshot.task_count)));
    if let Some(rgba) = RENDERED.with(|rendered| rendered.borrow().get(&badge).cloned()) {
        return Ok(rgba);
    }
    let (rgba, _, _) = render_tray_image(snapshot)?;
    let rgba = Rc::new(rgba);
    RENDERED.with(|rendered| rendered.borrow_mut().insert(badge, rgba.clone()));
    Ok(rgba)
}

fn render_tray_image(snapshot: &TraySnapshot) -> Result<(Vec<u8>, u32, u32)> {
    let svg = render_tray_svg(snapshot);
    let options = usvg::Options {
        fontdb: FONT_DB.clone(),
        ..Default::default()
    };
    let tree = Tree::from_str(&svg, &options).context("parse tray SVG")?;
    let mut pixmap = Pixmap::new(CANVAS_SIZE, CANVAS_SIZE).context("allocate tray pixmap")?;
    resvg::render(&tree, Transform::identity(), &mut pixmap.as_mut());
    Ok((downscale(&pixmap, OUTPUT_SIZE), OUTPUT_SIZE, OUTPUT_SIZE))
}

fn render_tray_svg(snapshot: &TraySnapshot) -> String {
    let base = base_layer_svg();
    if snapshot.task_count == 0 {
        return format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{CANVAS_SIZE}" height="{CANVAS_SIZE}" viewBox="0 0 {CANVAS_SIZE} {CANVAS_SIZE}">
  {base}
</svg>"##
        );
    }

    let fill = match snapshot.status {
        TrayStatus::Connected => "#3ed470",
        TrayStatus::Waiting => "#f5c044",
        TrayStatus::Error => "#ff5a5a",
    };
    let center_x = CANVAS_SIZE as f32 - BADGE_DIAMETER / 2.0 + BADGE_CENTER_OFFSET;
    let center_y = BADGE_DIAMETER / 2.0 - BADGE_CENTER_OFFSET;
    let label = badge_label(snapshot.task_count);
    let mut svg = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{CANVAS_SIZE}\" height=\"{CANVAS_SIZE}\" viewBox=\"0 0 {CANVAS_SIZE} {CANVAS_SIZE}\"><defs><style>.badge-label {{ font-family: \"Noto Sans JP\", \"SF Pro Display\", \"Segoe UI\", sans-serif; font-size: 16px; font-weight: 600; }}</style></defs>{base}<g>"
    );
    svg.push_str(&format!(
        "<circle cx=\"{center_x}\" cy=\"{center_y}\" r=\"{}\" fill=\"{fill}\" />",
        BADGE_DIAMETER / 2.0
    ));
    svg.push_str(&format!(
        "<text x=\"{center_x}\" y=\"{}\" text-anchor=\"middle\" dominant-baseline=\"middle\" fill=\"#ffffff\" class=\"badge-label\">{label}</text>",
        center_y + 1.0
    ));
    svg.push_str("</g></svg>");
    svg
}

fn badge_label(count: u32) -> String {
    if count > 999 {
        "1k+".to_owned()
    } else if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

fn base_layer_svg() -> String {
    let encoded = if cfg!(target_os = "macos") {
        BASE_ICON_DARWIN
    } else {
        BASE_ICON_OTHER
    };
    let encoded = encoded.lines().collect::<String>();
    format!(
        r##"<image href="data:image/png;base64,{encoded}" width="{CANVAS_SIZE}" height="{CANVAS_SIZE}" />"##
    )
}

fn downscale(source: &Pixmap, target: u32) -> Vec<u8> {
    let data = source.data();
    let width = source.width();
    let height = source.height();
    let ratio_x = width as f32 / target as f32;
    let ratio_y = height as f32 / target as f32;
    let mut output = vec![0; target as usize * target as usize * 4];
    for target_y in 0..target {
        for target_x in 0..target {
            let start_x = (target_x as f32 * ratio_x) as u32;
            let start_y = (target_y as f32 * ratio_y) as u32;
            let end_x = ((target_x + 1) as f32 * ratio_x).ceil() as u32;
            let end_y = ((target_y + 1) as f32 * ratio_y).ceil() as u32;
            let mut channels = [0_u32; 4];
            let mut count = 0_u32;
            for y in start_y..end_y.min(height) {
                for x in start_x..end_x.min(width) {
                    let index = ((y * width + x) * 4) as usize;
                    for channel in 0..4 {
                        channels[channel] += u32::from(data[index + channel]);
                    }
                    count += 1;
                }
            }
            let index = ((target_y * target + target_x) * 4) as usize;
            for channel in 0..4 {
                if let Some(value) = channels[channel].checked_div(count) {
                    output[index + channel] = value as u8;
                }
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_and_badge_labels_match_original_boundaries() {
        let mut snapshot = TraySnapshot::single("Chro", TrayStatus::Connected, 0);
        assert_eq!(tooltip_for(&snapshot), "No running tasks");
        snapshot.locale = Locale::Ja;
        assert_eq!(tooltip_for(&snapshot), "実行中のタスクはありません");
        snapshot.task_count = 3;
        assert_eq!(tooltip_for(&snapshot), "タスクを 3 件実行中");
        snapshot.locale = Locale::En;
        assert_eq!(tooltip_for(&snapshot), "3 running tasks");
        assert_eq!(badge_label(99), "99");
        assert_eq!(badge_label(100), "99+");
        assert_eq!(badge_label(999), "99+");
        assert_eq!(badge_label(1000), "1k+");
    }

    #[test]
    fn menu_ids_are_unambiguous() {
        assert_eq!(action_for_menu_id(STOP_ALL_ID), Some(TrayAction::StopAll));
        assert_eq!(action_for_menu_id(NEW_CHAT_ID), Some(TrayAction::NewChat));
        assert_eq!(action_for_menu_id(OPEN_ID), Some(TrayAction::OpenChro));
        assert_eq!(
            action_for_menu_id(SETTINGS_ID),
            Some(TrayAction::OpenSettings)
        );
        assert_eq!(
            action_for_menu_id("chro-tray-session:5d3e"),
            Some(TrayAction::OpenSession("5d3e".into()))
        );
        assert_eq!(
            action_for_menu_id("chro-tray-window:primary"),
            Some(TrayAction::FocusWindow("primary".into()))
        );
        assert_eq!(action_for_menu_id("chro-tray-unknown"), None);
    }

    fn labels(rows: &[MenuRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                MenuRow::Note(text) => format!("({text})"),
                MenuRow::Action { label, .. } => label.clone(),
                MenuRow::Window(window) => format!("[{}]", window.label),
                MenuRow::Separator => "-".into(),
            })
            .collect()
    }

    #[test]
    fn the_menu_lists_running_sessions_then_the_app_actions() {
        let mut snapshot = TraySnapshot::single("chro", TrayStatus::Connected, 2);
        snapshot.locale = Locale::Ja;
        snapshot.running_turns = 2;
        snapshot.sessions = vec![
            TraySession {
                task_id: "a".into(),
                label: "決済 Webhook の再試行を実装 · 18 分".into(),
            },
            TraySession {
                task_id: "b".into(),
                label: "iOS ビルドの署名エラー調査 · 6 分".into(),
            },
        ];
        assert_eq!(
            labels(&menu_rows(&snapshot)),
            [
                "(2 件実行中)",
                "決済 Webhook の再試行を実装 · 18 分",
                "iOS ビルドの署名エラー調査 · 6 分",
                "-",
                "新規チャット",
                "Chro を開く",
                "-",
                "設定…",
                "すべて停止して終了",
            ]
        );
        // Nothing in the menu names the runtime process or its address.
        for label in labels(&menu_rows(&snapshot)) {
            assert!(!label.contains("バックエンド") && !label.contains("127.0.0.1"));
        }

        snapshot.locale = Locale::En;
        snapshot.running_turns = 0;
        snapshot.sessions.clear();
        snapshot.windows.push(TrayWindow {
            id: "window-2".into(),
            label: "site".into(),
            focused: false,
        });
        assert_eq!(
            labels(&menu_rows(&snapshot)),
            [
                "(No running sessions)",
                "-",
                "New chat",
                "Open Chro",
                "[chro]",
                "[site]",
                "-",
                "Settings…",
                "Stop All and Quit",
            ]
        );
    }

    #[test]
    fn the_menu_counts_sessions_past_the_listed_rows() {
        let mut snapshot = TraySnapshot::single("chro", TrayStatus::Connected, 10);
        snapshot.sessions = (0..10)
            .map(|index| TraySession {
                task_id: index.to_string(),
                label: format!("session {index}"),
            })
            .collect();
        let rows = labels(&menu_rows(&snapshot));
        assert_eq!(rows[0], "(10 running)");
        assert_eq!(rows[SESSION_ROWS], format!("session {}", SESSION_ROWS - 1));
        assert_eq!(rows[SESSION_ROWS + 1], "(and 2 more)");
    }

    #[test]
    fn renderer_produces_the_native_eighteen_pixel_icon() {
        let (bytes, width, height) =
            render_tray_image(&TraySnapshot::single("Chro", TrayStatus::Error, 101)).unwrap();
        assert_eq!((width, height), (18, 18));
        assert_eq!(bytes.len(), 18 * 18 * 4);
        assert!(bytes.iter().any(|byte| *byte != 0));
    }

    #[test]
    fn a_badge_is_rendered_once() {
        // Every feed update can refresh the tray. Rendering reopens system
        // font files, so a badge already drawn must be reused.
        let one = tray_image(&TraySnapshot::single("Chro", TrayStatus::Waiting, 7)).unwrap();
        let again = tray_image(&TraySnapshot::single("Other", TrayStatus::Waiting, 7)).unwrap();
        let other = tray_image(&TraySnapshot::single("Chro", TrayStatus::Error, 7)).unwrap();
        assert!(std::rc::Rc::ptr_eq(&one, &again));
        assert!(!std::rc::Rc::ptr_eq(&one, &other));
        assert_eq!(
            *one,
            render_tray_image(&TraySnapshot::single("Chro", TrayStatus::Waiting, 7))
                .unwrap()
                .0
        );
    }
}
