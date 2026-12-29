//! The desktop's development servers, browsed remotely.
//!
//! The desktop lists the ports its projects' worktrees listen on and drives
//! one page in a headless browser. The phone reads that page as JPEG frames
//! and sends taps, scrolls, keys and navigation back. `localhost` on the phone
//! is the phone itself, so nothing here loads the page on the device.
use super::Client;
use crate::api::ApiError;
use crate::services::conversation::images::image_size;
use mobile_link::client::{RawRequest, RawResponse};
use mobile_link::routes::{LOCALHOST_PREVIEW, LOCALHOST_PREVIEW_ACTION};
use serde::{Deserialize, Deserializer, Serialize};
use std::future::Future;
use std::time::Duration;

/// How long the desktop may hold a frame request open before it answers
/// "unchanged"; the link's own deadline is longer.
const FRAME_WAIT: Duration = Duration::from_secs(25);
/// The largest frame accepted, in bytes and in pixels per side.
const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
const MAX_FRAME_SIDE: f32 = 4096.;

/// `GET /rpc/localhost-preview`: the detected ports and the open page.
/// An older desktop answers only `{"port": ...}`, its one shared port.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Overview {
    #[serde(default)]
    pub port: Option<u16>,
    /// Whether the desktop streams pages; older desktops cannot.
    #[serde(default)]
    pub screencast: bool,
    #[serde(default)]
    pub ports: Vec<DetectedPort>,
    #[serde(default)]
    pub session: Option<PreviewSession>,
}

impl Overview {
    /// The ports to offer: the detected ones, or the single port an older
    /// desktop was started with.
    pub fn listed_ports(&self) -> Vec<DetectedPort> {
        if self.ports.is_empty() {
            self.port.map(DetectedPort::bare).into_iter().collect()
        } else {
            self.ports.clone()
        }
    }
}

/// A port a project's process listens on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct DetectedPort {
    pub port: u16,
    #[serde(default)]
    pub process_name: Option<String>,
    #[serde(default)]
    pub project_name: Option<String>,
    #[serde(default)]
    pub worktree_branch: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

impl DetectedPort {
    pub fn bare(port: u16) -> Self {
        Self {
            port,
            ..Self::default()
        }
    }
}

/// The page the desktop is showing.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct PreviewSession {
    pub port: u16,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    /// `None` for a mode this build does not know.
    #[serde(default, deserialize_with = "known_view_mode")]
    pub view_mode: Option<ViewMode>,
    #[serde(default)]
    pub viewport_width: u32,
    #[serde(default)]
    pub viewport_height: u32,
    #[serde(default)]
    pub can_go_back: bool,
    #[serde(default)]
    pub can_go_forward: bool,
    #[serde(default)]
    pub loading: bool,
    /// Rises with every change, so an older answer never replaces a newer one.
    #[serde(default)]
    pub seq: u64,
    #[serde(default)]
    pub error: Option<String>,
}

impl PreviewSession {
    /// The address bar's text: the path when the page is on the session's
    /// port, the whole URL when it went elsewhere.
    pub fn address(&self) -> String {
        let url = self.url.as_deref().unwrap_or_default();
        for host in ["localhost", "127.0.0.1", "[::1]"] {
            let origin = format!("http://{host}:{}", self.port);
            match url.strip_prefix(&origin) {
                Some("") => return "/".into(),
                Some(rest) if rest.starts_with(['/', '?', '#']) => return rest.into(),
                _ => {}
            }
        }
        if url.is_empty() {
            "/".into()
        } else {
            url.into()
        }
    }

    /// Whether this state may replace `current`.
    pub fn supersedes(&self, current: Option<&Self>) -> bool {
        current.is_none_or(|current| self.port != current.port || self.seq >= current.seq)
    }
}

fn known_view_mode<'de, D: Deserializer<'de>>(de: D) -> Result<Option<ViewMode>, D::Error> {
    Ok(
        Option::<String>::deserialize(de)?.and_then(|mode| match mode.as_str() {
            "mobile" => Some(ViewMode::Mobile),
            "desktop" => Some(ViewMode::Desktop),
            _ => None,
        }),
    )
}

/// The width the desktop lays the page out at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    /// The phone's own width: the page's responsive layout.
    Mobile,
    /// A laptop's width, scaled down to fit.
    Desktop,
}

impl ViewMode {
    pub const DESKTOP_WIDTH: u32 = 1280;
    pub const STORAGE_KEY: &'static str = "chro.localhost.view-mode";

    pub fn key(self) -> &'static str {
        match self {
            Self::Mobile => "mobile",
            Self::Desktop => "desktop",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        [Self::Mobile, Self::Desktop]
            .into_iter()
            .find(|mode| mode.key() == key)
    }

    /// The page's viewport in CSS pixels for a stage of `width`×`height`
    /// points: the stage itself on a phone, or 1280 wide in its proportions.
    pub fn viewport(self, width: f32, height: f32) -> (u32, u32) {
        let (width, height) = (width.max(1.), height.max(1.));
        match self {
            Self::Mobile => (
                (width.round() as u32).clamp(320, 1024),
                (height.round() as u32).clamp(320, 2048),
            ),
            Self::Desktop => {
                let scaled = Self::DESKTOP_WIDTH as f32 * height / width;
                (
                    Self::DESKTOP_WIDTH,
                    (scaled.round() as u32).clamp(600, 2400),
                )
            }
        }
    }
}

/// A key the input dock sends on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Key {
    Enter,
    Backspace,
    Tab,
    Escape,
}

/// One `POST /rpc/localhost-preview` body. Points are normalized to the
/// frame: `0.0..=1.0` from its top left.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Open {
        port: u16,
        path: String,
        view_mode: ViewMode,
        viewport_width: u32,
        viewport_height: u32,
    },
    /// A path on the session's port, or a URL.
    Navigate {
        input: String,
    },
    Back,
    Forward,
    Reload,
    #[serde(rename = "view_mode")]
    SetViewMode {
        view_mode: ViewMode,
        viewport_width: u32,
        viewport_height: u32,
    },
    Tap {
        nx: f64,
        ny: f64,
    },
    /// Scrolls by `dx`, `dy` CSS pixels at the point.
    Wheel {
        nx: f64,
        ny: f64,
        dx: f64,
        dy: f64,
    },
    /// Types into the focused element, then presses Enter if `submit`.
    Type {
        text: String,
        submit: bool,
    },
    Key {
        key: Key,
    },
    Close,
}

pub fn overview(client: &Client) -> impl Future<Output = Result<Overview, ApiError>> + 'static {
    client.json(RawRequest::route(&LOCALHOST_PREVIEW, &[]))
}

/// Sends `action`; the answer is the page after it (none once closed).
pub fn act(
    client: &Client,
    action: &Action,
) -> impl Future<Output = Result<Option<PreviewSession>, ApiError>> + 'static {
    let closing = matches!(action, Action::Close);
    let reply = client.send(RawRequest::route(&LOCALHOST_PREVIEW_ACTION, &[]).body(action));
    async move {
        match reply.await? {
            RawResponse::Json { status, body }
                if closing && (200..300).contains(&status) && body["closed"] == true =>
            {
                Ok(None)
            }
            // A null acknowledgement also decodes as None.
            response => super::decode_json(response),
        }
    }
}

/// One answer to a frame request.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// A JPEG to show.
    Image(Vec<u8>),
    /// The page did not change while the desktop waited.
    Unchanged,
    /// The session is closed.
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The desktop does not stream pages.
    Unsupported,
    /// The link failed or the answer was not a frame.
    Lost,
}

/// Waits for the next frame; `force` asks for one even if nothing changed,
/// to draw again after (re)connecting.
pub fn frame(
    client: &Client,
    force: bool,
) -> impl Future<Output = Result<Frame, FrameError>> + 'static {
    let mut request = RawRequest::route(&LOCALHOST_PREVIEW, &[]).query("frame", "1");
    if force {
        request = request.query("force", "1");
    }
    let reply = client.send_within(request, Some(FRAME_WAIT));
    async move {
        match reply.await {
            Ok(reply) => read_frame(reply),
            Err(error) if error.code.as_str() == "forbidden" => Err(FrameError::Unsupported),
            Err(_) => Err(FrameError::Lost),
        }
    }
}

fn read_frame(reply: RawResponse) -> Result<Frame, FrameError> {
    match reply {
        RawResponse::Binary {
            status: 200,
            content_type,
            data,
        } if content_type == "image/jpeg"
            && data.starts_with(&[0xff, 0xd8])
            && data.len() <= MAX_FRAME_BYTES
            && image_size(&data).is_some_and(|(w, h)| w.max(h) <= MAX_FRAME_SIDE) =>
        {
            Ok(Frame::Image(data))
        }
        reply => match reply.status() {
            202 => Ok(Frame::Unchanged),
            204 => Ok(Frame::Ended),
            403..=405 => Err(FrameError::Unsupported),
            _ => Err(FrameError::Lost),
        },
    }
}

#[cfg(test)]
pub(crate) mod testing {
    /// A 2×1 grayscale baseline JPEG.
    pub const JPEG: &[u8] = &[
        0xff, 0xd8, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x10, 0x0b, 0x0c, 0x0e, 0x0c, 0x0a, 0x10, 0x0e,
        0x0d, 0x0e, 0x12, 0x11, 0x10, 0x13, 0x18, 0x28, 0x1a, 0x18, 0x16, 0x16, 0x18, 0x31, 0x23,
        0x25, 0x1d, 0x28, 0x3a, 0x33, 0x3d, 0x3c, 0x39, 0x33, 0x38, 0x37, 0x40, 0x48, 0x5c, 0x4e,
        0x40, 0x44, 0x57, 0x45, 0x37, 0x38, 0x50, 0x6d, 0x51, 0x57, 0x5f, 0x62, 0x67, 0x68, 0x67,
        0x3e, 0x4d, 0x71, 0x79, 0x70, 0x64, 0x78, 0x5c, 0x65, 0x67, 0x63, 0xff, 0xc0, 0x00, 0x0b,
        0x08, 0x00, 0x01, 0x00, 0x02, 0x01, 0x01, 0x11, 0x00, 0xff, 0xc4, 0x00, 0x14, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x03, 0xff, 0xc4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xda, 0x00, 0x08, 0x01, 0x01, 0x00,
        0x00, 0x3f, 0x00, 0x37, 0xff, 0xd9,
    ];
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::checkout::testing::{client, desk, reply};
    use serde_json::json;

    #[test]
    fn an_older_desktops_single_port_still_lists_and_decodes_safely() {
        let old: Overview = serde_json::from_value(json!({"port": 5173})).unwrap();
        assert!(!old.screencast);
        assert!(old.session.is_none());
        assert_eq!(old.listed_ports(), [DetectedPort::bare(5173)]);
        let none: Overview = serde_json::from_value(json!({"port": null})).unwrap();
        assert!(none.listed_ports().is_empty());
    }

    #[test]
    fn detected_ports_and_the_open_page_decode_from_the_overview() {
        let overview: Overview = serde_json::from_value(json!({
            "port": 5173,
            "screencast": true,
            "ports": [
                {"port": 5173, "process_name": "node", "project_name": "web-app",
                 "worktree_branch": "feat/auth", "url": "http://localhost:5173/"},
                {"port": 3000, "process_name": null, "extra": 1}
            ],
            "session": {
                "port": 5173, "url": "http://localhost:5173/dashboard?tab=1",
                "title": "Dashboard", "view_mode": "mobile", "viewport_width": 390,
                "viewport_height": 720, "can_go_back": true, "can_go_forward": false,
                "loading": false, "seq": 14, "error": null
            }
        }))
        .unwrap();
        assert!(overview.screencast);
        let ports = overview.listed_ports();
        assert_eq!(ports.len(), 2);
        assert_eq!(ports[0].project_name.as_deref(), Some("web-app"));
        assert_eq!(ports[0].worktree_branch.as_deref(), Some("feat/auth"));
        assert_eq!(ports[1], DetectedPort::bare(3000));
        let session = overview.session.unwrap();
        assert_eq!(session.view_mode, Some(ViewMode::Mobile));
        assert_eq!(session.address(), "/dashboard?tab=1");
        assert!(session.can_go_back && !session.can_go_forward);
        assert_eq!(session.seq, 14);
    }

    #[test]
    fn the_address_bar_shows_the_path_on_the_port_and_whole_urls_elsewhere() {
        let at = |url: Option<&str>| PreviewSession {
            port: 5173,
            url: url.map(str::to_owned),
            title: None,
            view_mode: None,
            viewport_width: 0,
            viewport_height: 0,
            can_go_back: false,
            can_go_forward: false,
            loading: false,
            seq: 0,
            error: None,
        };
        assert_eq!(at(Some("http://localhost:5173")).address(), "/");
        assert_eq!(at(Some("http://127.0.0.1:5173/#top")).address(), "/#top");
        assert_eq!(
            at(Some("http://localhost:51730/x")).address(),
            "http://localhost:51730/x"
        );
        assert_eq!(
            at(Some("https://example.org/a")).address(),
            "https://example.org/a"
        );
        assert_eq!(at(None).address(), "/");
        let newer = PreviewSession { seq: 3, ..at(None) };
        assert!(newer.supersedes(None));
        assert!(newer.supersedes(Some(&PreviewSession { seq: 2, ..at(None) })));
        assert!(!newer.supersedes(Some(&PreviewSession { seq: 4, ..at(None) })));
        let unknown: PreviewSession =
            serde_json::from_value(json!({"port": 1, "view_mode": "tablet"})).unwrap();
        assert_eq!(unknown.view_mode, None);
    }

    #[test]
    fn actions_serialize_to_the_frozen_wire_shapes() {
        let wire = |action: Action| serde_json::to_value(action).unwrap();
        assert_eq!(
            wire(Action::Open {
                port: 5173,
                path: "/".into(),
                view_mode: ViewMode::Mobile,
                viewport_width: 390,
                viewport_height: 720
            }),
            json!({"action": "open", "port": 5173, "path": "/", "view_mode": "mobile",
                   "viewport_width": 390, "viewport_height": 720})
        );
        assert_eq!(
            wire(Action::Navigate {
                input: "/login".into()
            }),
            json!({"action": "navigate", "input": "/login"})
        );
        for (action, name) in [
            (Action::Back, "back"),
            (Action::Forward, "forward"),
            (Action::Reload, "reload"),
            (Action::Close, "close"),
        ] {
            assert_eq!(wire(action), json!({ "action": name }));
        }
        assert_eq!(
            wire(Action::SetViewMode {
                view_mode: ViewMode::Desktop,
                viewport_width: 1280,
                viewport_height: 2363
            }),
            json!({"action": "view_mode", "view_mode": "desktop",
                   "viewport_width": 1280, "viewport_height": 2363})
        );
        assert_eq!(
            wire(Action::Tap { nx: 0.5, ny: 0.25 }),
            json!({"action": "tap", "nx": 0.5, "ny": 0.25})
        );
        assert_eq!(
            wire(Action::Wheel {
                nx: 0.5,
                ny: 0.5,
                dx: 0.,
                dy: 180.
            }),
            json!({"action": "wheel", "nx": 0.5, "ny": 0.5, "dx": 0.0, "dy": 180.0})
        );
        assert_eq!(
            wire(Action::Type {
                text: "alice".into(),
                submit: true
            }),
            json!({"action": "type", "text": "alice", "submit": true})
        );
        for (key, name) in [
            (Key::Enter, "Enter"),
            (Key::Backspace, "Backspace"),
            (Key::Tab, "Tab"),
            (Key::Escape, "Escape"),
        ] {
            assert_eq!(
                wire(Action::Key { key }),
                json!({"action": "key", "key": name})
            );
        }
    }

    #[test]
    fn viewports_follow_the_stage_on_a_phone_and_keep_1280_on_a_laptop() {
        assert_eq!(ViewMode::Mobile.viewport(390.4, 719.6), (390, 720));
        assert_eq!(ViewMode::Mobile.viewport(100., 100.), (320, 320));
        assert_eq!(ViewMode::Desktop.viewport(390., 720.), (1280, 2363));
        assert_eq!(ViewMode::Desktop.viewport(800., 300.), (1280, 600));
        for mode in [ViewMode::Mobile, ViewMode::Desktop] {
            assert_eq!(ViewMode::from_key(mode.key()), Some(mode));
        }
    }

    #[test]
    fn frames_are_jpegs_and_statuses_say_unchanged_ended_or_unsupported() {
        let binary = |status, content_type: &str, data: &[u8]| RawResponse::Binary {
            status,
            content_type: content_type.into(),
            data: data.to_vec(),
        };
        let empty = |status| RawResponse::Json {
            status,
            body: serde_json::Value::Null,
        };
        assert_eq!(
            read_frame(binary(200, "image/jpeg", testing::JPEG)),
            Ok(Frame::Image(testing::JPEG.to_vec()))
        );
        assert_eq!(read_frame(empty(202)), Ok(Frame::Unchanged));
        assert_eq!(read_frame(empty(204)), Ok(Frame::Ended));
        assert_eq!(read_frame(empty(404)), Err(FrameError::Unsupported));
        assert_eq!(read_frame(empty(500)), Err(FrameError::Lost));
        // An older desktop answers the overview to a frame request.
        assert_eq!(
            read_frame(RawResponse::Json {
                status: 200,
                body: json!({"port": 5173})
            }),
            Err(FrameError::Lost)
        );
        assert_eq!(
            read_frame(binary(200, "image/png", testing::JPEG)),
            Err(FrameError::Lost)
        );
        let oversized = |hi, lo| {
            let mut data = testing::JPEG.to_vec();
            // The SOF0 width, after the quantization table.
            let at = data.windows(2).position(|w| w == [0xff, 0xc0]).unwrap() + 7;
            data[at] = hi;
            data[at + 1] = lo;
            binary(200, "image/jpeg", &data)
        };
        assert!(read_frame(oversized(0x10, 0x00)).is_ok());
        assert_eq!(read_frame(oversized(0x10, 0x01)), Err(FrameError::Lost));
        let mut large = testing::JPEG.to_vec();
        large.resize(MAX_FRAME_BYTES + 1, 0);
        assert_eq!(
            read_frame(binary(200, "image/jpeg", &large)),
            Err(FrameError::Lost)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn close_accepts_both_acknowledgements_and_preserves_errors() {
        for (status, body, accepted) in [
            (200, json!({"closed": true}), true),
            (200, json!(null), true),
            (200, json!({"closed": false}), false),
            (403, json!({"closed": true}), false),
        ] {
            let desk = desk(
                move |method, path, _, request| {
                    assert_eq!(method, "POST");
                    assert_eq!(path, "/rpc/localhost-preview");
                    assert_eq!(request, &json!({"action": "close"}));
                    reply(status, body.clone())
                },
                |_, _| vec![],
            );
            let client = client(&desk);
            let result = act(&client, &Action::Close).await;
            if accepted {
                assert_eq!(result.unwrap(), None);
            } else {
                assert!(result.is_err());
            }
            client.link().stop();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn overview_frames_and_actions_travel_on_the_preview_route() {
        let desk = desk(
            |method, path, query, body| {
                assert_eq!(path, "/rpc/localhost-preview");
                match method {
                    "GET" if query.get("frame").is_some() => {
                        assert_eq!(query["force"], "1");
                        reply(202, serde_json::Value::Null)
                    }
                    "GET" => reply(200, json!({"port": 5173})),
                    "POST" => {
                        assert_eq!(body["action"], "reload");
                        reply(200, json!({"port": 5173, "seq": 2, "loading": true}))
                    }
                    _ => None,
                }
            },
            |_, _| vec![],
        );
        let client = client(&desk);
        assert_eq!(overview(&client).await.unwrap().port, Some(5173));
        assert_eq!(frame(&client, true).await, Ok(Frame::Unchanged));
        let state = act(&client, &Action::Reload).await.unwrap().unwrap();
        assert!(state.loading);
        assert_eq!(state.seq, 2);
        client.link().stop();
    }
}
