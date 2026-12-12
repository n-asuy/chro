//! Agent status, feedback and the release notes (agent-status-menu.tsx,
//! feedback-api.ts, changelog-parser.ts): the agent CLIs on the desktop's
//! PATH, the feedback the cloud API takes, and the releases this build
//! carries.
use super::Client;
use crate::api::ApiError;
use mobile_link::client::RawRequest;
use mobile_link::routes;
use serde::Deserialize;
use server_contract::BaseCodingAgent;

/// `/rpc/cli-status`: chro's server and the agent CLIs the desktop looked for.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CliStatus {
    pub agents: Vec<CliAgent>,
    pub server_version: String,
    #[serde(default)]
    pub latest_release: Option<String>,
    #[serde(default)]
    pub update_available: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CliAgent {
    /// The manifest name, e.g. `claude`.
    pub name: String,
    pub found: bool,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub install_hint: String,
}

/// One row of Settings › Agents: an agent and what the desktop found of its CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentRow {
    pub kind: BaseCodingAgent,
    pub status: CliAgent,
}

impl CliStatus {
    /// Agents on the desktop's machine, in the pane's order (agent-list.tsx).
    pub fn installed_agents(&self) -> Vec<AgentRow> {
        self.rows(true)
    }

    /// Agents the desktop looked for and did not find.
    pub fn missing_agents(&self) -> Vec<AgentRow> {
        self.rows(false)
    }

    fn rows(&self, found: bool) -> Vec<AgentRow> {
        BaseCodingAgent::ALL
            .into_iter()
            .filter_map(|kind| {
                self.agents
                    .iter()
                    .find(|a| a.found == found && agent_for_manifest_name(&a.name) == Some(kind))
                    .map(|status| AgentRow {
                        kind,
                        status: status.clone(),
                    })
            })
            .collect()
    }
}

/// The agent's name as the phone shows it.
pub fn agent_display_name(agent: BaseCodingAgent) -> &'static str {
    match agent {
        BaseCodingAgent::ClaudeCode => "Claude Code",
        BaseCodingAgent::Codex => "Codex",
        BaseCodingAgent::Pi => "pi",
        BaseCodingAgent::Gemini => "Gemini",
        BaseCodingAgent::Grok => "Grok",
        BaseCodingAgent::Antigravity => "Antigravity",
        BaseCodingAgent::Hermes => "Hermes",
    }
}

/// Where the agent's install guide and docs are.
pub fn agent_install_guide(agent: BaseCodingAgent) -> &'static str {
    match agent {
        BaseCodingAgent::ClaudeCode => "https://docs.anthropic.com/en/docs/claude-code/overview",
        BaseCodingAgent::Codex => "https://developers.openai.com/codex",
        BaseCodingAgent::Pi => "https://www.npmjs.com/package/@earendil-works/pi-coding-agent",
        BaseCodingAgent::Antigravity => "https://antigravity.google/docs/cli/install",
        BaseCodingAgent::Hermes => "https://hermes-agent.nousresearch.com/docs/",
        BaseCodingAgent::Gemini => "https://github.com/google-gemini/gemini-cli",
        BaseCodingAgent::Grok => "https://x.ai",
    }
}

/// The agent a `cli-status` manifest name stands for.
pub fn agent_for_manifest_name(name: &str) -> Option<BaseCodingAgent> {
    BaseCodingAgent::from_cli_name(name)
}

/// The display label of a manifest name.
pub fn label_for_manifest_name(name: &str) -> String {
    agent_for_manifest_name(name)
        .map(|agent| agent_display_name(agent).to_owned())
        .unwrap_or_else(|| name.to_owned())
}

/// The Agent status row's version text.
pub fn version_text(found: bool, version: Option<&str>) -> String {
    match version {
        Some(version) => version.to_owned(),
        None if found => "version n/a".into(),
        None => "not found".into(),
    }
}

/// The Agents pane's version of a detected executable.
pub fn executable_version(version: Option<&str>) -> String {
    version.unwrap_or("Version unavailable").to_owned()
}

/// The Agents pane's count beside "Installed".
pub fn detected(count: usize) -> String {
    format!("{count} detected")
}

/// Agent status of the active desktop.
#[derive(Clone)]
pub struct SystemService {
    client: Client,
}

impl SystemService {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    /// GET /rpc/cli-status.
    pub async fn cli_status(&self) -> Result<CliStatus, ApiError> {
        self.client
            .json(RawRequest::route(&routes::CLI_STATUS, &[]))
            .await
    }
}

/// The feedback menu's categories (feedback/feedback-api.ts).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackCategory {
    Feedback,
    Bug,
    Feature,
}

impl FeedbackCategory {
    pub const ALL: [Self; 3] = [Self::Feedback, Self::Bug, Self::Feature];

    pub fn wire(self) -> &'static str {
        match self {
            Self::Feedback => "feedback",
            Self::Bug => "bug",
            Self::Feature => "feature",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Feedback => "Give Feedback",
            Self::Bug => "Report a bug",
            Self::Feature => "Feature request",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::Feedback => "Share your thoughts & insights",
            Self::Bug => "Help us improve with your catches",
            Self::Feature => "Share your heart with us",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Feedback => "megaphone",
            Self::Bug => "bug",
            Self::Feature => "lightbulb",
        }
    }
}

/// Sends feedback to the cloud API the desktop posts to (`apps/api`), not
/// through the paired desktop.
#[derive(Clone, Debug)]
pub struct FeedbackSender {
    endpoint: String,
    app_version: Option<String>,
}

impl FeedbackSender {
    pub const ENDPOINT: &'static str = "https://api.chro-ai.com/feedback";

    pub fn new(endpoint: impl Into<String>, app_version: Option<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            app_version,
        }
    }

    /// The cloud API, with this build's release.
    pub fn production() -> Self {
        Self::new(Self::ENDPOINT, Some(current_version().to_owned()))
    }

    /// The JSON the API takes.
    pub fn body(&self, category: FeedbackCategory, message: &str) -> Vec<u8> {
        let mut body = serde_json::json!({
            "category": category.wire(),
            "message": message,
            "platform": "ios",
        });
        if let Some(version) = &self.app_version {
            body["appVersion"] = version.clone().into();
        }
        serde_json::to_vec(&body).expect("feedback encodes")
    }

    /// POSTs the feedback; a refusal carries the response text.
    pub fn send(
        &self,
        category: FeedbackCategory,
        message: &str,
    ) -> impl std::future::Future<Output = Result<(), String>> + 'static {
        let reply = platform_http::post_json(&self.endpoint, self.body(category, message));
        async move {
            let (status, body) = reply.await?;
            if (200..300).contains(&status) {
                return Ok(());
            }
            let text = String::from_utf8_lossy(&body).into_owned();
            Err(if text.is_empty() {
                format!("Feedback request failed with status {status}")
            } else {
                text
            })
        }
    }
}

/// One HTTPS POST over the system's URL session.
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod platform_http {
    use block2::RcBlock;
    use futures::channel::oneshot;
    use objc2_foundation::{
        NSData, NSError, NSHTTPURLResponse, NSMutableURLRequest, NSString, NSURLResponse,
        NSURLSession, NSURL,
    };
    use std::future::Future;
    use std::sync::Mutex;

    /// The status and body of the answer.
    pub fn post_json(
        url: &str,
        body: Vec<u8>,
    ) -> impl Future<Output = Result<(u16, Vec<u8>), String>> + 'static {
        let (reply, answer) = oneshot::channel::<Result<(u16, Vec<u8>), String>>();
        let started = start(url, &body, reply);
        async move {
            started?;
            answer
                .await
                .unwrap_or_else(|_| Err("the request was dropped".into()))
        }
    }

    fn start(
        url: &str,
        body: &[u8],
        reply: oneshot::Sender<Result<(u16, Vec<u8>), String>>,
    ) -> Result<(), String> {
        let url = NSURL::URLWithString(&NSString::from_str(url))
            .ok_or_else(|| format!("not a URL: {url}"))?;
        let request = NSMutableURLRequest::requestWithURL(&url);
        request.setHTTPMethod(&NSString::from_str("POST"));
        request.setValue_forHTTPHeaderField(
            Some(&NSString::from_str("application/json")),
            &NSString::from_str("Content-Type"),
        );
        request.setHTTPBody(Some(&NSData::with_bytes(body)));
        let reply = Mutex::new(Some(reply));
        let handler = RcBlock::new(
            move |data: *mut NSData, response: *mut NSURLResponse, error: *mut NSError| {
                // SAFETY: the session hands valid (or null) objects for the block's duration.
                let (data, response, error) =
                    unsafe { (data.as_ref(), response.as_ref(), error.as_ref()) };
                let result = match (error, response) {
                    (Some(error), _) => Err(error.localizedDescription().to_string()),
                    (None, Some(response)) => {
                        let status = response
                            .downcast_ref::<NSHTTPURLResponse>()
                            .map_or(0, |http| http.statusCode() as u16);
                        Ok((status, data.map(NSData::to_vec).unwrap_or_default()))
                    }
                    (None, None) => Err("no response".into()),
                };
                if let Some(reply) = reply.lock().ok().and_then(|mut r| r.take()) {
                    let _ = reply.send(result);
                }
            },
        );
        let session = NSURLSession::sharedSession();
        // SAFETY: the block only moves `Send` data and is called once, on the session's queue.
        let task = unsafe { session.dataTaskWithRequest_completionHandler(&request, &handler) };
        task.resume();
        Ok(())
    }
}

#[cfg(not(any(target_os = "ios", target_os = "macos")))]
mod platform_http {
    pub fn post_json(
        _url: &str,
        _body: Vec<u8>,
    ) -> impl std::future::Future<Output = Result<(u16, Vec<u8>), String>> + 'static {
        async { Err("feedback is sent from iOS and macOS only".to_owned()) }
    }
}

/// One released version and its bullet notes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// The version exactly as the heading writes it, e.g. `0.1.40`.
    pub version: String,
    pub notes: Vec<String>,
}

/// A run of note text, inline `code` or plain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineSegment {
    pub code: bool,
    pub text: String,
}

/// The chro release this build carries, without a leading `v`: the desktop
/// package's version, which build.rs reads from `apps/desktop/Cargo.toml`.
pub fn current_version() -> &'static str {
    env!("CHRO_RELEASE_VERSION")
}

/// The repository's CHANGELOG.md, built into the app as the desktop builds it in.
pub fn bundled_releases() -> Vec<Release> {
    parse_changelog(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../CHANGELOG.md"
    )))
}

/// `## <version>` starts a release; `- ` / `* ` lines are notes; a plain line
/// after a note continues it. Text before the first release is ignored.
pub fn parse_changelog(source: &str) -> Vec<Release> {
    let mut releases: Vec<Release> = Vec::new();
    for raw in source.replace("\r\n", "\n").split('\n') {
        if let Some(version) = heading(raw) {
            releases.push(Release {
                version,
                notes: Vec::new(),
            });
            continue;
        }
        let Some(release) = releases.last_mut() else {
            continue;
        };
        if let Some(note) = bullet(raw) {
            release.notes.push(note);
            continue;
        }
        let line = raw.trim_matches([' ', '\t']);
        if let (false, Some(last)) = (line.is_empty(), release.notes.last_mut()) {
            last.push(' ');
            last.push_str(line);
        }
    }
    releases
}

fn heading(line: &str) -> Option<String> {
    let rest = line.strip_prefix("##")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let version = rest.trim_matches([' ', '\t']);
    (!version.is_empty()).then(|| version.to_owned())
}

fn bullet(line: &str) -> Option<String> {
    let body = line.trim_start_matches([' ', '\t']);
    let after = body.strip_prefix(['-', '*'])?;
    if !after.starts_with(char::is_whitespace) {
        return None;
    }
    Some(after.trim_matches([' ', '\t']).to_owned())
}

/// Splits on backtick pairs; an unterminated backtick stays literal.
pub fn split_inline_code(text: &str) -> Vec<InlineSegment> {
    let mut segments = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some((before, after_open)) = rest.split_once('`') else {
            segments.push(InlineSegment {
                code: false,
                text: rest.to_owned(),
            });
            break;
        };
        let Some((code, after_close)) = after_open.split_once('`') else {
            segments.push(InlineSegment {
                code: false,
                text: rest.to_owned(),
            });
            break;
        };
        segments.push(InlineSegment {
            code: false,
            text: before.to_owned(),
        });
        segments.push(InlineSegment {
            code: true,
            text: code.to_owned(),
        });
        rest = after_close;
    }
    segments.retain(|s| !s.text.is_empty());
    segments
}

/// The heading label: `v` added unless the version already starts with one.
pub fn version_label(version: &str) -> String {
    if version.to_lowercase().starts_with('v') {
        version.to_owned()
    } else {
        format!("v{version}")
    }
}

/// Whether a changelog version is the running build's (system/changelog.ts).
pub fn is_current(version: &str, current: &str) -> bool {
    fn normalize(value: &str) -> &str {
        let trimmed = value.trim_matches([' ', '\t']);
        trimmed
            .strip_prefix(['v', 'V'])
            .unwrap_or(trimmed)
            .trim_matches([' ', '\t'])
    }
    let current = normalize(current);
    !current.is_empty() && normalize(version) == current
}

#[cfg(test)]
mod tests {
    use super::*;
    use mobile_link::client::testing::{default_answer, ok, FakeDesk};
    use serde_json::json;

    async fn client(desk: &FakeDesk) -> Client {
        let link = desk.link(&desk.offer().device_token);
        link.start();
        Client::new(link, tokio::runtime::Handle::current())
    }

    #[tokio::test(start_paused = true)]
    async fn reads_the_agent_clis_from_the_desktop() {
        let desk = FakeDesk::new();
        desk.answer(|r| match r.params["path"].as_str() {
            Some("/rpc/cli-status") => vec![ok(
                &r.id,
                json!({"status": 200, "body": {
                    "agents": [
                        {"name": "codex", "found": true, "path": "/bin/codex", "source": "PATH", "version": "0.9", "install_hint": "npm i -g codex"},
                        {"name": "claude", "found": true, "path": "/bin/claude", "source": "PATH", "version": null, "install_hint": "npm i -g claude"},
                        {"name": "gemini", "found": false, "path": null, "source": null, "version": null, "install_hint": "npm i -g gemini"},
                        {"name": "git", "found": true, "path": "/bin/git", "source": "PATH", "version": "2", "install_hint": ""}
                    ],
                    "server_version": "0.1.65", "latest_release": "v0.1.66", "update_available": true
                }}),
            )],
            _ => default_answer(r),
        });
        let client = client(&desk).await;
        let system = SystemService::new(client.clone());
        let status = system.cli_status().await.unwrap();
        assert!(status.update_available);
        let installed: Vec<_> = status
            .installed_agents()
            .into_iter()
            .map(|r| r.kind)
            .collect();
        assert_eq!(
            installed,
            [BaseCodingAgent::ClaudeCode, BaseCodingAgent::Codex]
        );
        assert_eq!(status.missing_agents()[0].kind, BaseCodingAgent::Gemini);
        client.link().stop();
    }

    #[test]
    fn version_and_label_texts_follow_the_desktop() {
        assert_eq!(version_text(true, None), "version n/a");
        assert_eq!(version_text(false, None), "not found");
        assert_eq!(label_for_manifest_name("claude"), "Claude Code");
        assert_eq!(label_for_manifest_name("git"), "git");
    }

    #[test]
    fn the_changelog_parses_as_the_desktop_reads_it() {
        let releases = parse_changelog(
            "# Changelog\n\nintro\n\n## 0.1.2\n\n- First `code` note\n  continued here\n* Second\n\n## v0.1.1\n- Old\n##nope\n",
        );
        assert_eq!(releases.len(), 2);
        assert_eq!(releases[0].version, "0.1.2");
        assert_eq!(
            releases[0].notes,
            ["First `code` note continued here", "Second"]
        );
        assert_eq!(releases[1].notes, ["Old ##nope"]);
        assert_eq!(
            split_inline_code("a `b` c `d"),
            [
                InlineSegment {
                    code: false,
                    text: "a ".into()
                },
                InlineSegment {
                    code: true,
                    text: "b".into()
                },
                InlineSegment {
                    code: false,
                    text: " c `d".into()
                },
            ]
        );
        assert_eq!(version_label("0.1.2"), "v0.1.2");
        assert_eq!(version_label("v0.1.1"), "v0.1.1");
        assert!(is_current("v0.1.2", " 0.1.2"));
        assert!(!is_current("0.1.2", ""));
        assert!(!bundled_releases().is_empty());
    }

    /// The phone ships with the desktop release, so it names that release.
    #[test]
    fn the_build_carries_the_desktop_release() {
        let metadata: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../scripts/release-metadata.json"
        )))
        .unwrap();
        assert_eq!(metadata["version"], current_version());
    }

    /// A one-request HTTP server that answers `status` with `body`.
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    async fn http_stub(
        status: u16,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let n = socket.read(&mut buffer).await.unwrap();
                request.extend_from_slice(&buffer[..n]);
                let text = String::from_utf8_lossy(&request);
                if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if rest.len() >= length {
                        break;
                    }
                }
            }
            let reply = format!(
                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (format!("http://{address}/feedback"), task)
    }

    #[cfg(any(target_os = "ios", target_os = "macos"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn feedback_posts_to_the_cloud_api_and_reports_a_refusal() {
        let (endpoint, request) = http_stub(200, "").await;
        FeedbackSender::new(endpoint, Some("0.1.65".into()))
            .send(FeedbackCategory::Bug, "It broke")
            .await
            .unwrap();
        let request = request.await.unwrap();
        assert!(request.starts_with("POST /feedback"));
        let body: serde_json::Value =
            serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            body,
            json!({"category": "bug", "message": "It broke", "platform": "ios", "appVersion": "0.1.65"})
        );

        let (endpoint, _request) = http_stub(429, "slow down").await;
        let refused = FeedbackSender::new(endpoint, None)
            .send(FeedbackCategory::Feedback, "Hi")
            .await
            .unwrap_err();
        assert_eq!(refused, "slow down");
    }

    #[cfg(not(any(target_os = "ios", target_os = "macos")))]
    #[tokio::test]
    async fn feedback_reports_that_other_platforms_cannot_send() {
        let refused = FeedbackSender::new("http://127.0.0.1:9/feedback", None)
            .send(FeedbackCategory::Bug, "It broke")
            .await
            .unwrap_err();
        assert_eq!(refused, "feedback is sent from iOS and macOS only");
    }
}
