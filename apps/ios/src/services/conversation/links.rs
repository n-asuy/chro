//! What a reply's text names (desktop: session/components/file-path-utils.ts,
//! path-link.ts, web-address.ts, markdown-image-source.ts).
//!
//! A path-like string becomes a link only once the desktop confirms it names
//! something that exists, so a link that is shown always opens. The shape
//! test keeps obvious non-candidates from costing a probe; the candidates of
//! one text are probed together.
use super::super::checkout::CheckoutScope;
use super::super::Client;
use crate::api::ApiError;
use mobile_link::client::RawRequest;
use mobile_link::routes;
use regex::Regex;
use server_contract::{PathProbe, PathProbeBatchResponse, PathProbeRequest};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern compiles")
}

/// Explicit links use the start of a source range. Images use just the path.
fn local_reference(value: &str, with_position: bool) -> Option<String> {
    static FRAGMENT: LazyLock<Regex> =
        LazyLock::new(|| regex(r"#L([0-9]+)(?:C([0-9]+))?(?:-L[0-9]+(?:C[0-9]+)?)?$"));
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^[a-z][a-z0-9+.-]*:"));
    static DRIVE: LazyLock<Regex> = LazyLock::new(|| regex(r"^[A-Za-z]:[\\/]"));
    static POSITION: LazyLock<Regex> =
        LazyLock::new(|| regex(r"^[A-Za-z][A-Za-z0-9_+.-]*:[0-9]+(?::[0-9]+)?$"));
    static RESERVED: LazyLock<Regex> =
        LazyLock::new(|| regex(r"(?i)^(javascript|data|file|https?|tel|mailto):"));
    let fragment = FRAGMENT.captures(value);
    let mut path = fragment
        .as_ref()
        .map_or(value, |caps| &value[..caps.get(0).unwrap().start()]);
    let file_url = path
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("file://"));
    if file_url {
        let rest = &path[7..];
        let slash = rest.find('/')?;
        if slash != 0 && !rest[..slash].eq_ignore_ascii_case("localhost") {
            return None;
        }
        path = &rest[slash..];
        if path.contains(['?', '#']) {
            return None;
        }
    }
    let decoded = percent_decoded(path);
    let mut path = decoded.trim();
    if file_url {
        if path[1..].starts_with(['/', '\\']) {
            return None;
        }
        if DRIVE.is_match(&path[1..]) {
            path = &path[1..];
        }
    }
    if path.is_empty()
        || path.chars().any(char::is_control)
        || RESERVED.is_match(path)
        || (SCHEME.is_match(path) && !DRIVE.is_match(path) && !POSITION.is_match(path))
    {
        return None;
    }
    let mut target = path.to_owned();
    if let Some(caps) = fragment.filter(|_| with_position) {
        target.push(':');
        target.push_str(&caps[1]);
        if let Some(column) = caps.get(2) {
            target.push(':');
            target.push_str(column.as_str());
        }
    }
    Some(target)
}

/// The first tier of turning agent output into a link: a free shape test.
pub fn looks_like_file_path(text: &str) -> bool {
    static EXTENSION: LazyLock<Regex> =
        LazyLock::new(|| regex(r"\.[A-Za-z0-9]{1,12}(?::\d+(?::\d+)?)?$"));
    let trimmed = text.trim();
    let normalized;
    let trimmed = if trimmed.contains([':', '#', '%']) {
        let Some(path) = local_reference(trimmed, true) else {
            return false;
        };
        normalized = path;
        normalized.as_str()
    } else {
        trimmed
    };
    if trimmed.chars().count() > 512 {
        return false;
    }
    if trimmed.chars().any(|c| "\n\r\t`'\"<>".contains(c)) {
        return false;
    }
    if trimmed.matches(' ').count() > 3 {
        return false;
    }
    if trimmed.starts_with('#') || trimmed == "/" || trimmed == "//" {
        return false;
    }
    trimmed.contains('/') || EXTENSION.is_match(trimmed)
}

/// Web address recognition (web-address.ts): the last label decides, from a
/// curated set of top-level domains that file extensions do not collide with.
pub fn web_address(value: &str) -> Option<String> {
    const DOMAINS: &[&str] = &[
        "com", "net", "org", "edu", "gov", "int", "info", "biz", "io", "ai", "dev", "app", "co",
        "cloud", "page", "site", "tech", "xyz", "blog", "wiki", "news", "live", "chat", "email",
        "link", "shop", "store", "studio", "design", "space", "world", "media", "systems", "tools",
        "me", "tv", "cc", "gg", "fm", "ly", "jp", "us", "uk", "ca", "au", "nz", "de", "fr", "it",
        "es", "nl", "be", "ch", "at", "se", "fi", "dk", "ie", "pt", "cz", "gr", "il", "tr", "ru",
        "cn", "kr", "tw", "hk", "sg", "in", "id", "th", "vn", "ph", "br", "mx", "za",
    ];
    static LABEL: LazyLock<Regex> = LazyLock::new(|| regex(r"^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$"));
    static UNSAFE: LazyLock<Regex> = LazyLock::new(|| regex(r#"[\s`'"<>\\]"#));
    static HTTP: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^https?://"));
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^[a-z][a-z0-9+.-]*:"));
    static LOCAL: LazyLock<Regex> = LazyLock::new(|| regex(r"^[/.~#]"));
    let is_web_host = |host: &str| {
        let host = host.to_lowercase();
        let labels: Vec<&str> = host.split('.').collect();
        labels.len() >= 2
            && labels.iter().all(|l| LABEL.is_match(l))
            && DOMAINS.contains(labels.last().expect("two labels"))
    };
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 512 || UNSAFE.is_match(trimmed) {
        return None;
    }
    if HTTP.is_match(trimmed) {
        let rest = &trimmed[trimmed.find("://").expect("a scheme") + 3..];
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host = authority.rsplit('@').next().unwrap_or_default();
        let host = host.split(':').next().unwrap_or_default();
        return (is_web_host(host) || host.eq_ignore_ascii_case("localhost"))
            .then(|| trimmed.to_owned());
    }
    if SCHEME.is_match(trimmed) || LOCAL.is_match(trimmed) {
        return None;
    }
    let host = trimmed.split(['/', '?', '#']).next().unwrap_or_default();
    is_web_host(host).then(|| format!("https://{trimmed}"))
}

/// Where a Markdown link goes (markdown.tsx `resolveSafeHref`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkDestination {
    /// An address the system opens: http(s), mailto or tel.
    Web(String),
    /// A heading or a rejected destination. Neither opens an external resource.
    Anchor,
    /// A path on the desktop: a link only once it is known to exist.
    Path(String),
}

impl LinkDestination {
    pub fn of(href: &str) -> Self {
        static SYSTEM: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^(https?:|mailto:|tel:)"));
        let trimmed = href.trim();
        if trimmed.starts_with('#') {
            return Self::Anchor;
        }
        if let Some(url) = web_address(trimmed) {
            return Self::Web(url);
        }
        if SYSTEM.is_match(trimmed) {
            return Self::Web(trimmed.to_owned());
        }
        local_reference(trimmed, true).map_or(Self::Anchor, Self::Path)
    }
}

/// `%XX` escapes decoded; text that is not valid UTF-8 afterwards stays as written.
pub fn percent_decoded(text: &str) -> String {
    if !text.contains('%') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(byte) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// Where an image an agent wrote into its reply is loaded from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImageSource {
    /// Loads as written, from the web.
    Remote(String),
    /// The bytes are in the message (`data:`).
    Inline(Vec<u8>),
    /// An image the user attached: the canonical `.chro-context/<file>` path.
    Attached(String),
    /// Names its file outright: loads at once, and the load is the existence check.
    Absolute(String),
    /// Resolved like any other path reference first.
    Relative(String),
    /// Nothing to load.
    Unusable,
}

impl ImageSource {
    pub fn of(source: &str) -> Self {
        static HTTP: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^https?://"));
        static DATA: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^data:image/"));
        static ATTACHED: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:^|/)\.chro-context/[^/]+$"));
        static ABSOLUTE: LazyLock<Regex> = LazyLock::new(|| regex(r"^(?:/[^/]|/$|[A-Za-z]:[\\/])"));
        let trimmed = source.trim();
        if HTTP.is_match(trimmed) {
            return Self::Remote(trimmed.to_owned());
        }
        if DATA.is_match(trimmed) {
            return inline_data(trimmed).map_or(Self::Unusable, Self::Inline);
        }
        let Some(path) = local_reference(trimmed, false) else {
            return Self::Unusable;
        };
        if let Some(found) = ATTACHED.find(&path) {
            let path = found.as_str();
            return Self::Attached(path.strip_prefix('/').unwrap_or(path).to_owned());
        }
        if ABSOLUTE.is_match(&path) {
            Self::Absolute(path)
        } else {
            Self::Relative(path)
        }
    }

    /// The chip's name for an image that cannot be shown (yet): the last path
    /// component of its caption, else of its source.
    pub fn chip_label(alt: &str, source: &str) -> String {
        let label = if !alt.is_empty() {
            alt
        } else if !source.is_empty() {
            source
        } else {
            "image"
        };
        let name = label.rsplit('/').next().unwrap_or(label);
        if name.chars().count() <= 24 {
            name.to_owned()
        } else {
            format!("{}...", name.chars().take(21).collect::<String>())
        }
    }
}

fn inline_data(source: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let (head, body) = source.split_once(',')?;
    let data = if head.to_lowercase().ends_with(";base64") {
        let cleaned: String = percent_decoded(body)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        base64::engine::general_purpose::STANDARD
            .decode(cleaned)
            .ok()?
    } else {
        percent_decoded(body).into_bytes()
    };
    (!data.is_empty()).then_some(data)
}

/// Where a conversation's references resolve: its session's worktree, else the project.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LinkScope {
    pub project_id: String,
    pub session_id: Option<String>,
}

/// Something a reference names that the phone can open.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PathTarget {
    pub project_id: String,
    /// The session whose worktree holds it; None in the project's checkout.
    pub session_id: Option<String>,
    /// Relative to that checkout.
    pub path: String,
    pub line: Option<u32>,
    pub is_directory: bool,
}

impl PathTarget {
    pub fn checkout(&self) -> CheckoutScope {
        match &self.session_id {
            Some(session) => CheckoutScope::Run(session.clone()),
            None => CheckoutScope::Project(self.project_id.clone()),
        }
    }
}

/// A checkout root the phone may open files in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    pub path: String,
    pub session_id: Option<String>,
}

/// The target a probed path names in one of `roots`; None for misses and for
/// paths outside every root (another project, the home folder).
pub fn target_of(probe: &PathProbe, roots: &[Root], project_id: &str) -> Option<PathTarget> {
    if !probe.exists {
        return None;
    }
    let absolute = canonical(probe.absolute_path.as_deref()?);
    roots.iter().find_map(|root| {
        let base = canonical(root.path.strip_suffix('/').unwrap_or(&root.path));
        if base.is_empty() {
            return None;
        }
        let relative = absolute
            .strip_prefix(&format!("{base}/"))?
            .trim_end_matches('/');
        // Probes preserve the spelling in the prompt. Drop harmless current
        // directory components, but never try to resolve a parent traversal.
        let mut steps = Vec::new();
        for step in relative.split('/') {
            match step {
                "" | ".." => return None,
                "." => continue,
                name => steps.push(name),
            }
        }
        (!steps.is_empty()).then(|| PathTarget {
            project_id: project_id.to_owned(),
            session_id: root.session_id.clone(),
            path: steps.join("/"),
            line: probe.line,
            is_directory: probe.kind.as_deref() == Some("directory"),
        })
    })
}

/// macOS links `/tmp` and `/var` to `/private`: both spellings name one folder.
fn canonical(path: &str) -> String {
    for prefix in ["/private/tmp/", "/private/var/"] {
        if path.starts_with(prefix) {
            return path["/private".len()..].to_owned();
        }
    }
    path.to_owned()
}

/// What is known of a reference.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer<T> {
    /// Not asked yet, being asked, or the last ask could not be made.
    Unknown,
    Missing,
    Found(T),
}

impl<T> Answer<T> {
    pub fn found(&self) -> Option<&T> {
        match self {
            Self::Found(value) => Some(value),
            _ => None,
        }
    }
}

enum Known<T> {
    Found(T),
    Missing(Instant),
    /// The ask failed this many times in a row; asked again after a backoff.
    Failed(u32, Instant),
}

/// Answers by key, asked for in batches: found answers stay (up to a
/// capacity, oldest first out), misses are asked again after their lifetime,
/// failures after a growing backoff (use-path-link.tsx).
pub struct Answers<K, T> {
    known: HashMap<K, Known<T>>,
    order: VecDeque<K>,
    asking: HashSet<K>,
    capacity: usize,
    miss_lifetime: Duration,
}

impl<K: Clone + Eq + std::hash::Hash, T: Clone> Answers<K, T> {
    pub fn new(capacity: usize, miss_lifetime: Duration) -> Self {
        Self {
            known: HashMap::new(),
            order: VecDeque::new(),
            asking: HashSet::new(),
            capacity,
            miss_lifetime,
        }
    }

    pub fn get(&self, key: &K) -> Answer<T> {
        match self.known.get(key) {
            Some(Known::Found(value)) => Answer::Found(value.clone()),
            Some(Known::Missing(_)) => Answer::Missing,
            Some(Known::Failed(..)) | None => Answer::Unknown,
        }
    }

    /// The keys to ask about now (marked as being asked).
    pub fn take_due(&mut self, keys: impl IntoIterator<Item = K>, now: Instant) -> Vec<K> {
        let mut due = Vec::new();
        for key in keys {
            if self.asking.contains(&key) || due.contains(&key) {
                continue;
            }
            let ready = match self.known.get(&key) {
                None => true,
                Some(Known::Found(_)) => false,
                Some(Known::Missing(at)) => now.duration_since(*at) >= self.miss_lifetime,
                Some(Known::Failed(failures, at)) => {
                    now.duration_since(*at) >= retry_delay(*failures)
                }
            };
            if ready {
                due.push(key);
            }
        }
        self.asking.extend(due.iter().cloned());
        due
    }

    /// The answers to an ask: what is not in `found` is missing.
    pub fn settle(&mut self, asked: &[K], found: HashMap<K, T>, now: Instant) {
        let mut found = found;
        for key in asked {
            self.asking.remove(key);
            let known = match found.remove(key) {
                Some(value) => Known::Found(value),
                None => Known::Missing(now),
            };
            self.insert(key.clone(), known);
        }
    }

    /// An ask that could not be made: its keys stay unknown and are asked again later.
    pub fn fail(&mut self, asked: &[K], now: Instant) {
        for key in asked {
            self.asking.remove(key);
            let failures = match self.known.get(key) {
                Some(Known::Failed(n, _)) => n + 1,
                _ => 1,
            };
            self.insert(key.clone(), Known::Failed(failures, now));
        }
    }

    fn insert(&mut self, key: K, known: Known<T>) {
        if self.known.insert(key.clone(), known).is_none() {
            self.order.push_back(key);
        }
        while self.order.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.known.remove(&oldest);
            }
        }
    }

    /// Lets every found answer go (a conversation left the screen).
    pub fn forget(&mut self) {
        self.known.clear();
        self.order.clear();
    }
}

/// How long to wait before asking again after `failures` asks that could not be made.
pub fn retry_delay(failures: u32) -> Duration {
    Duration::from_secs((1u64 << (failures.max(1) - 1).min(5)).min(30))
}

/// The server's `MAX_PROBE_PATHS`.
const PROBE_BATCH: usize = 256;
/// Conversations can name unbounded distinct paths; keep the recent ones.
const PATH_CAPACITY: usize = 2048;
const PATH_MISS_LIFETIME: Duration = Duration::from_secs(30);

/// Resolves a conversation's path references against its scope.
#[derive(Clone)]
pub struct PathLinks {
    client: Client,
    calls: super::super::checkout::PanelCalls,
    scope: LinkScope,
    answers: Arc<Mutex<Answers<String, PathTarget>>>,
}

impl PathLinks {
    pub fn new(client: Client, scope: LinkScope) -> Self {
        Self {
            calls: super::super::checkout::PanelCalls::new(client.clone()),
            client,
            scope,
            answers: Arc::new(Mutex::new(Answers::new(PATH_CAPACITY, PATH_MISS_LIFETIME))),
        }
    }

    pub fn scope(&self) -> &LinkScope {
        &self.scope
    }

    /// What `text` names; text that cannot be a path is missing without being asked about.
    pub fn resolution(&self, text: &str) -> Answer<PathTarget> {
        let trimmed = text.trim();
        if !looks_like_file_path(trimmed) {
            return Answer::Missing;
        }
        self.answers.lock().unwrap().get(&trimmed.to_owned())
    }

    /// The target `text` opens, once known.
    pub fn target(&self, text: &str) -> Option<PathTarget> {
        self.resolution(text).found().cloned()
    }

    /// What an attachment's path names. It is a path by construction, so it
    /// is asked about whatever its shape (`docs`, `Makefile`).
    pub fn attached(&self, path: &str) -> Answer<PathTarget> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Answer::Missing;
        }
        self.answers.lock().unwrap().get(&trimmed.to_owned())
    }

    /// Asks about the texts not known yet; resolves when the answers are in.
    /// Returns whether anything was asked.
    pub fn resolve(
        &self,
        texts: impl IntoIterator<Item = String>,
    ) -> Option<impl std::future::Future<Output = ()> + Send + 'static> {
        self.ask(
            texts
                .into_iter()
                .map(|t| t.trim().to_owned())
                .filter(|t| looks_like_file_path(t))
                .collect(),
        )
    }

    /// `resolve` for attachments' paths, which are asked about whatever their shape.
    pub fn resolve_attached(
        &self,
        paths: impl IntoIterator<Item = String>,
    ) -> Option<impl std::future::Future<Output = ()> + Send + 'static> {
        self.ask(
            paths
                .into_iter()
                .map(|p| p.trim().to_owned())
                .filter(|p| !p.is_empty())
                .collect(),
        )
    }

    fn ask(
        &self,
        candidates: Vec<String>,
    ) -> Option<impl std::future::Future<Output = ()> + Send + 'static> {
        let due = self
            .answers
            .lock()
            .unwrap()
            .take_due(candidates, Instant::now());
        if due.is_empty() {
            return None;
        }
        let this = self.clone();
        let task = self.client.runtime().spawn(async move {
            let mut start = 0;
            while start < due.len() {
                let batch = due[start..(start + PROBE_BATCH).min(due.len())].to_vec();
                start += batch.len();
                match this.probe(&batch).await {
                    Ok(found) => this
                        .answers
                        .lock()
                        .unwrap()
                        .settle(&batch, found, Instant::now()),
                    Err(_) => this.answers.lock().unwrap().fail(&batch, Instant::now()),
                }
            }
        });
        Some(async move {
            task.await.ok();
        })
    }

    async fn probe(&self, texts: &[String]) -> Result<HashMap<String, PathTarget>, ApiError> {
        let request = match &self.scope.session_id {
            Some(session) => RawRequest::route(&routes::TASK_PROBE_PATHS, &[session]),
            None => RawRequest::route(&routes::PROBE_PATHS.project, &[&self.scope.project_id]),
        };
        let answer: PathProbeBatchResponse = self
            .calls
            .json(request.body(&PathProbeRequest {
                paths: texts.to_vec(),
            }))
            .await?;
        if answer.results.len() != texts.len() {
            return Err(ApiError::new(
                server_contract::operator::ErrorCode::Internal,
                "Unexpected response from the desktop.",
            ));
        }
        if !answer.results.iter().any(|r| r.exists) {
            return Ok(HashMap::new());
        }
        let roots = self.roots().await?;
        Ok(texts
            .iter()
            .zip(&answer.results)
            .filter_map(|(text, probe)| {
                target_of(probe, &roots, &self.scope.project_id).map(|t| (text.clone(), t))
            })
            .collect())
    }

    /// The session's worktree (when it has one), then the project. A checkout
    /// whose place could not be read fails the ask: what lies in it is not
    /// known to be missing.
    pub async fn roots(&self) -> Result<Vec<Root>, ApiError> {
        let files = super::super::files::FilesService::new(self.calls.clone());
        let mut roots = Vec::new();
        if let Some(session) = &self.scope.session_id {
            match files
                .checkout_root(&CheckoutScope::Run(session.clone()))
                .await
            {
                Ok(path) => roots.push(Root {
                    path,
                    session_id: Some(session.clone()),
                }),
                Err(error) if error.is(server_contract::operator::ErrorCode::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        match files
            .checkout_root(&CheckoutScope::Project(self.scope.project_id.clone()))
            .await
        {
            Ok(path) => roots.push(Root {
                path,
                session_id: None,
            }),
            Err(error) if error.is(server_contract::operator::ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
        Ok(roots)
    }

    /// The file an absolute path names outright, in the checkouts the phone may read.
    pub async fn target_of_absolute(&self, path: &str) -> Result<Option<PathTarget>, ApiError> {
        let probe = PathProbe {
            exists: true,
            kind: Some("file".into()),
            absolute_path: Some(path.to_owned()),
            root: None,
            relative_path: None,
            line: None,
            column: None,
        };
        Ok(target_of(
            &probe,
            &self.roots().await?,
            &self.scope.project_id,
        ))
    }

    pub fn calls(&self) -> &super::super::checkout::PanelCalls {
        &self.calls
    }

    pub fn client(&self) -> &Client {
        &self.client
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_path_shapes_are_probed() {
        for yes in [
            "src/main.rs",
            "README.md",
            "a.rs:12",
            "a.rs:12:3",
            "dir/",
            "my file.txt",
        ] {
            assert!(looks_like_file_path(yes), "{yes}");
        }
        for no in [
            "useState",
            "https://x.dev/a",
            "#heading",
            "/",
            "a b c d e.md",
            "`x`.rs",
            "",
            "cargo build --release",
        ] {
            assert!(!looks_like_file_path(no), "{no}");
        }
    }

    #[test]
    fn web_addresses_need_a_known_top_level_domain() {
        assert_eq!(
            web_address("chro-ai.com").as_deref(),
            Some("https://chro-ai.com")
        );
        assert_eq!(
            web_address("https://x.dev/a").as_deref(),
            Some("https://x.dev/a")
        );
        assert_eq!(
            web_address("http://localhost:3000/").as_deref(),
            Some("http://localhost:3000/")
        );
        assert_eq!(web_address("README.md"), None);
        assert_eq!(web_address("./a.com"), None);
        assert_eq!(web_address("https://foo.zzz"), None);
    }

    #[test]
    fn link_destinations_split_web_anchors_and_paths() {
        assert_eq!(LinkDestination::of("#top"), LinkDestination::Anchor);
        assert_eq!(
            LinkDestination::of("mailto:a@b.c"),
            LinkDestination::Web("mailto:a@b.c".into())
        );
        assert_eq!(
            LinkDestination::of("main.rs:12"),
            LinkDestination::Path("main.rs:12".into())
        );
        assert_eq!(
            LinkDestination::of("docs/a%20b.md"),
            LinkDestination::Path("docs/a b.md".into())
        );
    }

    #[test]
    fn local_file_links_keep_the_start_of_the_range() {
        for (href, target) in [
            (
                "file:///Users/me/My%20File.rs#L10-L20",
                "/Users/me/My File.rs:10",
            ),
            (
                "file://localhost/Users/me/a.rs#L10C2-L20C4",
                "/Users/me/a.rs:10:2",
            ),
            ("file:///C:/repo/main.rs#L12", "C:/repo/main.rs:12"),
            ("src/a.rs#L10C2", "src/a.rs:10:2"),
            ("a.rs#L10-L20", "a.rs:10"),
        ] {
            assert!(looks_like_file_path(href));
            assert_eq!(
                LinkDestination::of(href),
                LinkDestination::Path(target.into())
            );
        }
        assert_eq!(
            ImageSource::of("file:///My%20Board.svg"),
            ImageSource::Absolute("/My Board.svg".into())
        );
        for href in [
            "file://remote-host/share/a.svg",
            "file://localhost@host/x.svg",
            "file:////host/x.svg",
            "file:///%5Chost/x.svg",
            "file:///%2Fhost/x.svg",
            "javascript:x/a.svg#L1",
            "javascript:123",
            "data:42",
            "data:text/plain,a.svg",
            "ftp://host/a.svg",
        ] {
            assert!(!looks_like_file_path(href), "{href}");
            assert_eq!(LinkDestination::of(href), LinkDestination::Anchor);
            assert_eq!(ImageSource::of(href), ImageSource::Unusable);
        }
    }

    #[test]
    fn image_sources_are_told_apart() {
        assert_eq!(
            ImageSource::of("https://x.dev/a.png"),
            ImageSource::Remote("https://x.dev/a.png".into())
        );
        assert_eq!(
            ImageSource::of("data:image/png;base64,aGk="),
            ImageSource::Inline(b"hi".to_vec())
        );
        assert_eq!(
            ImageSource::of("/w/.chro-context/x.png"),
            ImageSource::Attached(".chro-context/x.png".into())
        );
        assert_eq!(
            ImageSource::of("/Users/me/shot.png"),
            ImageSource::Absolute("/Users/me/shot.png".into())
        );
        assert_eq!(
            ImageSource::of("docs/shot%201.png"),
            ImageSource::Relative("docs/shot 1.png".into())
        );
        assert_eq!(ImageSource::of(" "), ImageSource::Unusable);
        assert_eq!(ImageSource::chip_label("", "a/b/c.png"), "c.png");
        assert_eq!(
            ImageSource::chip_label("a-very-long-caption-for-the-image", ""),
            "a-very-long-caption-f..."
        );
    }

    #[test]
    fn probes_open_only_inside_the_phones_checkouts() {
        let roots = [
            Root {
                path: "/var/w/s1/".into(),
                session_id: Some("s1".into()),
            },
            Root {
                path: "/repo".into(),
                session_id: None,
            },
        ];
        let probe = |path: &str, kind: &str| PathProbe {
            exists: true,
            kind: Some(kind.into()),
            absolute_path: Some(path.into()),
            root: None,
            relative_path: None,
            line: Some(4),
            column: None,
        };
        let worktree =
            target_of(&probe("/private/var/w/s1/src/a.rs", "file"), &roots, "p").unwrap();
        assert_eq!(worktree.session_id.as_deref(), Some("s1"));
        assert_eq!(
            (worktree.path.as_str(), worktree.line),
            ("src/a.rs", Some(4))
        );
        let project = target_of(&probe("/repo/docs", "directory"), &roots, "p").unwrap();
        assert_eq!(project.session_id, None);
        assert!(project.is_directory);
        assert_eq!(
            target_of(&probe("/elsewhere/a.rs", "file"), &roots, "p"),
            None
        );
        assert_eq!(target_of(&probe("/repo", "directory"), &roots, "p"), None);
        let folder = target_of(&probe("/repo/docs/", "directory"), &roots, "p").unwrap();
        assert_eq!(folder.path, "docs");
        let relative = target_of(&probe("/repo/./src/./a.rs", "file"), &roots, "p").unwrap();
        assert_eq!(relative.path, "src/a.rs");
        assert_eq!(relative.line, Some(4));
        for escaping in [
            "/repo/src/../../etc/passwd",
            "/repo/../other/a.rs",
            "/repo/./../other/a.rs",
            "/repo/.",
            "/repo//a.rs",
        ] {
            assert_eq!(
                target_of(&probe(escaping, "file"), &roots, "p"),
                None,
                "{escaping}"
            );
        }
    }

    #[test]
    fn answers_ask_once_keep_hits_and_retry_misses_and_failures_later() {
        let mut answers: Answers<String, u32> = Answers::new(2, Duration::from_secs(30));
        let t0 = Instant::now();
        let due = answers.take_due(["a".to_owned(), "b".to_owned(), "a".to_owned()], t0);
        assert_eq!(due, ["a", "b"]);
        assert!(
            answers.take_due(["a".to_owned()], t0).is_empty(),
            "being asked"
        );
        answers.settle(&due, HashMap::from([("a".to_owned(), 1)]), t0);
        assert_eq!(answers.get(&"a".to_owned()), Answer::Found(1));
        assert_eq!(answers.get(&"b".to_owned()), Answer::Missing);
        assert!(answers
            .take_due(["b".to_owned()], t0 + Duration::from_secs(29))
            .is_empty());
        let again = answers.take_due(["b".to_owned()], t0 + Duration::from_secs(30));
        assert_eq!(again, ["b"]);
        answers.fail(&again, t0);
        assert_eq!(answers.get(&"b".to_owned()), Answer::Unknown);
        assert!(answers.take_due(["b".to_owned()], t0).is_empty());
        assert_eq!(
            answers.take_due(["b".to_owned()], t0 + retry_delay(1)),
            ["b"]
        );
        answers.settle(&["c".to_owned()], HashMap::from([("c".to_owned(), 3)]), t0);
        assert_eq!(
            answers.get(&"a".to_owned()),
            Answer::Unknown,
            "evicted first"
        );
        assert_eq!(retry_delay(10), Duration::from_secs(30));
    }
}
