//! Adapt the existing normalized tool stream. Do not present raw command
//! lines, form values or URL credentials in a capture.
use backend_protocol::{ActionType, DisplayEntry, NormalizedEntryType, NormalizedToolStatus};
use serde_json::Value;

#[derive(Clone, Debug, Default)]
pub(super) struct Step {
    pub key: String,
    pub action: String,
    pub target: String,
    pub title: String,
    pub url: String,
    pub profile: String,
    pub port: Option<u16>,
    pub image: Option<String>,
    pub bounds: Option<[f32; 4]>,
    pub cursor: Option<[f32; 2]>,
    pub viewport: Option<[f32; 2]>,
    /// The wire timestamp of the tool call, for "screen at HH:MM".
    pub at: Option<String>,
    pub waiting: bool,
    pub manual: bool,
    pub count: usize,
    pub last: bool,
}

/// What a step did, in the words the conversation shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verb {
    Open,
    Capture,
    Click,
    Type,
    Read,
    Scroll,
    Wait,
    Other,
}

impl Verb {
    fn of(action: &str) -> Self {
        let action = action.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| action.contains(w));
        if has(&["screenshot", "capture"]) {
            Self::Capture
        } else if has(&[
            "open", "navigate", "goto", "visit", "back", "forward", "reload",
        ]) {
            Self::Open
        } else if has(&["click", "hover", "drag", "tap"]) {
            Self::Click
        } else if has(&["fill", "type", "select", "check", "press", "upload", "key"]) {
            Self::Type
        } else if has(&["scroll"]) {
            Self::Scroll
        } else if has(&["wait"]) {
            Self::Wait
        } else if has(&[
            "get", "read", "snapshot", "text", "title", "url", "eval", "extract", "find", "content",
        ]) {
            Self::Read
        } else {
            Self::Other
        }
    }
}

/// A sign-in, consent or verification page: an identity host such as
/// `auth.example.com`, or a login/OAuth path on any host.
pub(super) fn sign_in_page(url: &str) -> bool {
    let Ok(url) = url::Url::parse(url) else {
        return false;
    };
    let label = url
        .host_str()
        .and_then(|host| host.split('.').next())
        .unwrap_or_default();
    matches!(label, "auth" | "login" | "signin" | "accounts" | "sso")
        || url.path_segments().into_iter().flatten().any(|segment| {
            matches!(
                segment.to_ascii_lowercase().as_str(),
                "login"
                    | "signin"
                    | "sign-in"
                    | "sign_in"
                    | "oauth"
                    | "oauth2"
                    | "authorize"
                    | "sso"
                    | "saml"
            )
        })
}

fn browser_name(name: &str) -> bool {
    name.split([':', '.', '/', '_', '-'])
        .any(|part| part.eq_ignore_ascii_case("browser"))
}

fn command_args(command: &str) -> Option<impl Iterator<Item = &str>> {
    if !command.contains("agent-browser") {
        return None;
    }
    let mut words = command
        .split_whitespace()
        .map(|s| s.trim_matches(['\'', '"']));
    let mut executable = true;
    while let Some(word) = words.next() {
        let name = word.rsplit('/').next()?;
        if executable && name.split('@').next() == Some("agent-browser") {
            return Some(words);
        }
        executable = matches!(word, "&&" | "||" | "|" | "-c" | "-lc")
            || word.ends_with(';')
            || (executable
                && (matches!(
                    name,
                    "npx" | "bunx" | "pnpm" | "exec" | "env" | "command" | "dlx" | "-y" | "--yes"
                ) || word.contains('=')));
    }
    None
}

pub(in crate::shell) fn is_browser(display: &DisplayEntry) -> bool {
    let Some(NormalizedEntryType::ToolUse {
        tool_name,
        action_type,
        ..
    }) = display.normalized().map(|e| &e.entry_type)
    else {
        return false;
    };
    match action_type.as_ref() {
        ActionType::CommandRun { command, .. } => command_args(command).is_some(),
        ActionType::Tool {
            tool_name: inner, ..
        } => browser_name(inner) || browser_name(tool_name),
        _ => browser_name(tool_name),
    }
}

pub(super) fn login(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "ログイン",
        "人間確認",
        "本人確認",
        "認証",
        "login",
        "log in",
        "sign in",
        "sign-in",
        "captcha",
        "human verification",
        "verify you",
        "takeover",
        "handoff",
        "手動操作",
    ]
    .iter()
    .any(|term| lower.contains(term))
}

fn field<'a>(value: &'a Value, names: &[&str]) -> Option<&'a str> {
    names
        .iter()
        .find_map(|k| value.get(k)?.as_str())
        .filter(|s| !s.is_empty())
}

fn coordinates<const N: usize>(v: &Value, keys: [&str; N]) -> Option<[f32; N]> {
    let mut point = [0.; N];
    for (i, k) in keys.iter().enumerate() {
        point[i] = v.get(k).or_else(|| v.get(i))?.as_f64()? as f32;
        if !point[i].is_finite() {
            return None;
        }
    }
    Some(point)
}

impl Step {
    pub(super) fn parse(display: &DisplayEntry) -> Option<Self> {
        if !is_browser(display) {
            return None;
        }
        let entry = display.normalized()?;
        let NormalizedEntryType::ToolUse {
            tool_name,
            action_type,
            status,
        } = &entry.entry_type
        else {
            return None;
        };
        let mut step = Self {
            key: display.key.clone(),
            at: entry.timestamp.clone(),
            ..Default::default()
        };
        match action_type.as_ref() {
            ActionType::CommandRun {
                command, result, ..
            } => {
                let mut args = command_args(command)?;
                while let Some(word) = args.next() {
                    match word {
                        "--profile" | "--session" => {
                            step.profile = args.next().unwrap_or_default().into()
                        }
                        "--cdp" | "--port" => step.port = args.next().and_then(|s| s.parse().ok()),
                        "--browser" | "--executable-path" | "--state" => {
                            args.next();
                        }
                        option if option.starts_with("--profile=") => {
                            step.profile = option[10..].to_owned()
                        }
                        option if option.starts_with("--cdp=") => {
                            step.port = option[6..].parse().ok()
                        }
                        option if option.starts_with('-') => {}
                        action => {
                            step.action = action.into();
                            if let Some(arg) = args.next() {
                                step.set_url(arg);
                                if action == "screenshot" {
                                    step.set_image(arg)
                                }
                                if matches!(
                                    action,
                                    "click" | "hover" | "fill" | "type" | "select" | "check"
                                ) {
                                    step.target = arg.into()
                                }
                            }
                            break;
                        }
                    }
                }
                if let Some(out) = result.as_ref().and_then(|r| r.output.as_deref()) {
                    step.text(out)
                }
            }
            ActionType::Tool {
                tool_name,
                arguments,
                result,
            } => {
                step.action = tool_name
                    .rsplit([':', '.'])
                    .next()?
                    .rsplit("__")
                    .next()?
                    .trim_start_matches("browser_")
                    .into();
                if let Some(args) = arguments {
                    step.read(args, 0)
                }
                if let Some(result) = result {
                    step.read(&result.value, 0)
                }
            }
            _ => step.action = tool_name.clone(),
        }
        if let Some(metadata) = &entry.metadata {
            step.read(metadata, 0)
        }
        if step.image.is_none() && !entry.content.contains("agent-browser") {
            step.text(&entry.content)
        }
        step.waiting |= matches!(status, NormalizedToolStatus::PendingApproval { .. })
            && (login(&entry.content) || login(&step.action) || login(&step.url));
        if matches!(
            step.action.as_str(),
            "takeover"
                | "request_takeover"
                | "request_user_takeover"
                | "handoff"
                | "browser_handoff"
        ) {
            step.waiting = true
        }
        Some(step)
    }

    pub(super) fn verb(&self) -> Verb {
        Verb::of(&self.action)
    }

    /// The page without its scheme: `admin.example.com/settings`.
    pub(super) fn page(&self) -> &str {
        let page = self
            .url
            .split_once("://")
            .map_or(self.url.as_str(), |(_, rest)| rest);
        page.strip_suffix('/').unwrap_or(page)
    }

    pub(super) fn host(&self) -> &str {
        let page = self.page();
        page.split('/').next().unwrap_or(page)
    }

    /// The element a step acted on, or else the page it was on.
    pub(super) fn subject(&self) -> &str {
        if self.target.is_empty() {
            self.page()
        } else {
            &self.target
        }
    }

    fn set_url(&mut self, s: &str) {
        if !s.starts_with("https://") && !s.starts_with("http://") {
            return;
        }
        if let Ok(mut url) = url::Url::parse(s) {
            url.set_query(None);
            url.set_fragment(None);
            let _ = url.set_username("");
            let _ = url.set_password(None);
            self.url = url.into();
        }
    }

    fn set_image(&mut self, s: &str) {
        let s = s.strip_prefix("file://").unwrap_or(s);
        if s.starts_with("data:image/")
            || (!s.contains("://")
                && [".png", ".jpg", ".jpeg", ".webp"]
                    .iter()
                    .any(|ext| s.to_ascii_lowercase().ends_with(ext)))
        {
            self.image = Some(s.to_owned())
        }
    }

    fn text(&mut self, s: &str) {
        let s = s.trim();
        if s.starts_with(['{', '[']) {
            if let Ok(v) = serde_json::from_str::<Value>(s) {
                self.read(&v, 1);
                return;
            }
        }
        for line in s.lines() {
            if let Some(title) = line
                .trim()
                .strip_prefix("Page Title: ")
                .or_else(|| line.trim().strip_prefix("Title: "))
            {
                self.title = title.into()
            }
            for word in line.split_whitespace() {
                let word = word
                    .rsplit("](")
                    .next()
                    .unwrap_or(word)
                    .trim_matches(['\'', '"', ')', '(', '`', ',']);
                self.set_url(word);
                self.set_image(word)
            }
            if let Some((_, path)) = line.split_once("Screenshot saved to ") {
                self.set_image(path.trim().trim_matches(['\'', '"']))
            }
        }
    }

    fn read(&mut self, v: &Value, depth: usize) {
        if depth > 6 {
            return;
        }
        match v {
            Value::Array(values) => {
                for item in values {
                    self.read(item, depth + 1)
                }
                return;
            }
            Value::String(s) => {
                self.text(s);
                return;
            }
            Value::Object(_) => {}
            _ => return,
        }
        if let Some(s) = field(v, &["action", "operation", "method"]) {
            self.action = s.into()
        }
        if let Some(s) = field(v, &["title", "pageTitle", "page_title"]) {
            self.title = s.into()
        }
        if let Some(s) = field(v, &["url", "pageUrl", "page_url"]) {
            self.set_url(s);
            if s.starts_with("data:image/") {
                self.set_image(s)
            }
        }
        if let Some(s) = field(v, &["profile", "profileName", "session"]) {
            self.profile = s.into()
        }
        if let Some(p) = v
            .get("port")
            .or_else(|| v.get("cdpPort"))
            .or_else(|| v.get("cdp_port"))
        {
            self.port = p
                .as_u64()
                .and_then(|p| p.try_into().ok())
                .or_else(|| p.as_str()?.parse().ok())
        }
        if let Some(s) = field(v, &["target", "element", "selector", "ref"])
            .or_else(|| field(&v["target"], &["label", "name", "selector"]))
        {
            self.target = s.into()
        }
        if let Some(s) = field(
            v,
            &[
                "screenshot",
                "screenshot_path",
                "imagePath",
                "image_path",
                "screenshotDataUrl",
                "screenshotPath",
                "image",
                "image_url",
                "dataUrl",
                "data_url",
                "path",
                "filename",
                "filePath",
            ],
        ) {
            self.set_image(s)
        }
        if v["type"] == "image" {
            if let (Some(mime), Some(data)) =
                (field(v, &["mimeType", "mime_type"]), v["data"].as_str())
            {
                if matches!(mime, "image/png" | "image/jpeg" | "image/webp") {
                    self.image = Some(format!("data:{mime};base64,{data}"))
                }
            }
        }
        self.viewport = coordinates(&v["viewport"], ["width", "height"])
            .filter(|p| p[0] > 0. && p[1] > 0.)
            .or(self.viewport);
        self.cursor = coordinates(&v["cursor"], ["x", "y"])
            .or_else(|| coordinates(v, ["x", "y"]))
            .or(self.cursor);
        self.bounds = [
            &v["bounds"],
            &v["targetRect"],
            &v["target_rect"],
            &v["target"],
            &v["target"]["bounds"],
            &v["boundingBox"],
            &v["rect"],
        ]
        .iter()
        .find_map(|b| coordinates(b, ["x", "y", "width", "height"]))
        .or(self.bounds);
        self.waiting |= v["requires_human"] == true
            || v["requiresLogin"] == true
            || v["requires_login"] == true
            || v["requiresHuman"] == true
            || v["handoff"] == true
            || matches!(
                field(v, &["status", "state"]),
                Some("waiting_for_user" | "login_required" | "captcha" | "handoff" | "needs_human")
            );
        self.manual |= v["manual"] == true
            || v["manualControl"] == true
            || v["manual_control"] == true
            || v["recording"] == false
            || matches!(
                field(v, &["state", "status"]),
                Some("manual" | "manual_control" | "recording_off")
            );
        for key in [
            "content",
            "result",
            "data",
            "page",
            "browser",
            "capture",
            "text",
            "screenshot",
            "image",
            "structuredContent",
            "structured_content",
            "image_url",
        ] {
            if let Some(child) = v.get(key) {
                if key == "data" && child.is_string() {
                    continue;
                }
                self.read(child, depth + 1)
            }
        }
    }
}
