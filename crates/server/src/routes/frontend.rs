use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::{
    body::Body,
    extract::{Extension, Request},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
};
use sha2::{Digest, Sha256};

/// The GPUI web build is supplied separately from the native server binary.
/// Its `build.json` is checked once at startup: a bundle built for another
/// wire revision would misread the API, so it is never served. The bundle
/// is indexed at the same time and treated as immutable while the server
/// runs: every file's validator is the hash of its bytes then.
#[derive(Clone)]
pub(crate) enum WebBundle {
    Unconfigured,
    Ready(Arc<BundleFiles>),
    /// Why the configured bundle is refused, naming both revisions.
    Incompatible(String),
}

#[derive(serde::Deserialize)]
struct BuildStamp {
    protocol: String,
}

impl WebBundle {
    /// Reads and hashes the whole bundle; call it off the async workers.
    pub(crate) fn load() -> Self {
        let bundle = match std::env::var_os("CHRO_WEB_BUNDLE") {
            Some(root) => Self::at(PathBuf::from(root)),
            None => Self::Unconfigured,
        };
        if let Self::Incompatible(reason) = &bundle {
            tracing::warn!(reason, "web client bundle refused");
        }
        bundle
    }

    fn at(root: PathBuf) -> Self {
        let expected = server_contract::WEB_PROTOCOL;
        let stamp = std::fs::read(root.join("build.json"))
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                serde_json::from_slice::<BuildStamp>(&bytes).map_err(|error| error.to_string())
            });
        match stamp {
            Ok(stamp) if stamp.protocol == expected => match BundleFiles::index(&root) {
                Ok(files) => Self::Ready(Arc::new(files)),
                Err(error) => Self::Incompatible(format!(
                    "Web client bundle at {} could not be read: {error}",
                    root.display()
                )),
            },
            Ok(stamp) => Self::Incompatible(format!(
                "Web client bundle protocol {} does not match server protocol {expected}. Install the web bundle from the same release as chro-server.",
                stamp.protocol
            )),
            Err(error) => Self::Incompatible(format!(
                "Web client bundle at {} has no readable build.json ({error}); server protocol is {expected}.",
                root.display()
            )),
        }
    }
}

/// Every servable file of a bundle, by its `/`-separated relative path.
pub(crate) struct BundleFiles {
    files: HashMap<String, BundleFile>,
}

struct BundleFile {
    content_type: HeaderValue,
    identity: Representation,
    /// `<file>.br` beside it.
    brotli: Option<Representation>,
    /// `<file>.gz` beside it.
    gzip: Option<Representation>,
}

/// One stored form of a file.
#[derive(Clone)]
struct Representation {
    path: PathBuf,
    /// Strong validator: the quoted SHA-256 of the bytes.
    etag: HeaderValue,
    encoding: Option<&'static str>,
}

impl BundleFiles {
    fn index(root: &Path) -> std::io::Result<Self> {
        let root = std::fs::canonicalize(root)?;
        let mut stored = HashMap::new();
        collect(&root, &root, &mut stored)?;
        let variant = |relative: &str, suffix: &str, encoding: &'static str| {
            stored
                .get(&format!("{relative}.{suffix}"))
                .map(|form: &Representation| Representation {
                    encoding: Some(encoding),
                    ..form.clone()
                })
        };
        let files = stored
            .iter()
            .map(|(relative, identity)| {
                let file = BundleFile {
                    content_type: content_type(relative),
                    identity: identity.clone(),
                    brotli: variant(relative, "br", "br"),
                    gzip: variant(relative, "gz", "gzip"),
                };
                (relative.clone(), file)
            })
            .collect();
        Ok(Self { files })
    }
}

/// Hash every regular file under `directory` that resolves inside `root`.
/// Symlinks are followed only to files inside the root; directories are
/// entered only when they are real directories, so a link cannot loop.
fn collect(
    root: &Path,
    directory: &Path,
    stored: &mut HashMap<String, Representation>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect(root, &path, stored)?;
            continue;
        }
        let Ok(resolved) = std::fs::canonicalize(&path) else {
            continue;
        };
        if !resolved.starts_with(root) || !resolved.is_file() {
            continue;
        }
        let Some(relative) = path
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .map(|relative| relative.replace(std::path::MAIN_SEPARATOR, "/"))
        else {
            continue;
        };
        let etag = HeaderValue::from_str(&format!("\"{}\"", sha256_hex(&resolved)?))
            .expect("a hex digest is a valid header value");
        stored.insert(
            relative,
            Representation {
                path: resolved,
                etag,
                encoding: None,
            },
        );
    }
    Ok(())
}

fn sha256_hex(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 16];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn content_type(relative: &str) -> HeaderValue {
    let mime = if relative.ends_with(".wasm") {
        "application/wasm".to_owned()
    } else {
        mime_guess::from_path(relative)
            .first_or_octet_stream()
            .to_string()
    };
    HeaderValue::from_str(&mime).unwrap_or(HeaderValue::from_static("application/octet-stream"))
}

/// The content codings a request accepts, from `Accept-Encoding`: a coding
/// is accepted when it is listed, or covered by `*`, with a non-zero
/// quality. Brotli is preferred over gzip when both are; identity is the
/// fallback.
struct AcceptedEncodings {
    brotli: bool,
    gzip: bool,
}

impl AcceptedEncodings {
    fn from_headers(headers: &HeaderMap) -> Self {
        let mut explicit: HashMap<String, bool> = HashMap::new();
        let mut wildcard = false;
        for value in headers.get_all(header::ACCEPT_ENCODING) {
            let Ok(value) = value.to_str() else { continue };
            for item in value.split(',') {
                let mut parts = item.split(';');
                let coding = parts.next().unwrap_or("").trim().to_ascii_lowercase();
                if coding.is_empty() {
                    continue;
                }
                let accepted = parts
                    .rev()
                    .find_map(|parameter| {
                        let (name, value) = parameter.split_once('=')?;
                        name.trim()
                            .eq_ignore_ascii_case("q")
                            .then(|| value.trim().parse::<f32>().ok())
                            .flatten()
                    })
                    .is_none_or(|quality| quality > 0.0);
                if coding == "*" {
                    wildcard = accepted;
                } else {
                    explicit.insert(coding, accepted);
                }
            }
        }
        let accepts = |coding: &str| explicit.get(coding).copied().unwrap_or(wildcard);
        Self {
            brotli: accepts("br"),
            gzip: accepts("gzip"),
        }
    }
}

impl BundleFile {
    fn negotiate(&self, accepted: &AcceptedEncodings) -> &Representation {
        let brotli = self.brotli.as_ref().filter(|_| accepted.brotli);
        let gzip = self.gzip.as_ref().filter(|_| accepted.gzip);
        brotli.or(gzip).unwrap_or(&self.identity)
    }

    fn has_variants(&self) -> bool {
        self.brotli.is_some() || self.gzip.is_some()
    }
}

/// `If-None-Match` matches when it is `*` or lists the tag; the comparison
/// is weak (RFC 9110 13.1.2), so `W/` prefixes are ignored.
fn none_match(headers: &HeaderMap, etag: &HeaderValue) -> bool {
    let tag = etag.as_bytes();
    headers.get_all(header::IF_NONE_MATCH).iter().any(|value| {
        value.as_bytes().split(|byte| *byte == b',').any(|item| {
            let item = item.trim_ascii();
            item == b"*" || item.strip_prefix(b"W/").unwrap_or(item) == tag
        })
    })
}

pub(crate) async fn serve_fallback(
    Extension(bundle): Extension<WebBundle>,
    req: Request,
) -> Response {
    let mut response = serve(&bundle, req.method(), req.uri().path(), req.headers()).await;
    for (name, value) in [
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-embedder-policy", "require-corp"),
        ("cross-origin-resource-policy", "same-origin"),
        ("x-content-type-options", "nosniff"),
        // Revalidate on every load: an upgraded server must never pair with
        // a cached older wasm, and an unchanged file costs a 304.
        ("cache-control", "no-cache"),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn serve(bundle: &WebBundle, method: &Method, path: &str, headers: &HeaderMap) -> Response {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let files = match bundle {
        WebBundle::Ready(files) => files,
        WebBundle::Unconfigured => {
            return (StatusCode::NOT_FOUND, "Web client bundle is not configured. Set CHRO_WEB_BUNDLE to the directory containing index.html, JavaScript and wasm files.").into_response();
        }
        WebBundle::Incompatible(reason) => {
            return (StatusCode::SERVICE_UNAVAILABLE, reason.clone()).into_response();
        }
    };
    let path = path.trim_start_matches('/');
    let relative = if path.is_empty() { "index.html" } else { path };
    if Path::new(relative)
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(file) = files.files.get(relative) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let chosen = file.negotiate(&AcceptedEncodings::from_headers(headers));

    let mut response = Response::builder().header(header::ETAG, chosen.etag.clone());
    if file.has_variants() {
        response = response.header(header::VARY, "Accept-Encoding");
    }
    if none_match(headers, &chosen.etag) {
        return response
            .status(StatusCode::NOT_MODIFIED)
            .body(Body::empty())
            .unwrap();
    }
    let Ok(bytes) = tokio::fs::read(&chosen.path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some(encoding) = chosen.encoding {
        response = response.header(header::CONTENT_ENCODING, encoding);
    }
    response
        .header(header::CONTENT_TYPE, file.content_type.clone())
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(if *method == Method::HEAD {
            Body::empty()
        } else {
            Body::from(bytes)
        })
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_stamp(root: &Path, protocol: &str) {
        std::fs::write(
            root.join("build.json"),
            serde_json::json!({"version": "test", "protocol": protocol}).to_string(),
        )
        .unwrap();
    }

    async fn body(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    #[tokio::test]
    async fn bundle_without_a_matching_build_stamp_is_unavailable() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("index.html"), "<!doctype html>").unwrap();
        let missing = WebBundle::at(directory.path().to_path_buf());
        write_stamp(directory.path(), "0-older");
        let older = WebBundle::at(directory.path().to_path_buf());
        std::fs::write(directory.path().join("build.json"), "{").unwrap();
        let corrupt = WebBundle::at(directory.path().to_path_buf());
        for (bundle, named) in [
            (missing, "build.json"),
            (older, "0-older"),
            (corrupt, "build.json"),
        ] {
            let response = serve_fallback(Extension(bundle), Request::new(Body::empty())).await;
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
            let text = body(response).await;
            assert!(text.contains(named), "{text}");
            assert!(text.contains(server_contract::WEB_PROTOCOL), "{text}");
        }
    }

    #[tokio::test]
    async fn missing_bundle_has_a_clear_not_found_response() {
        let response = serve_fallback(
            Extension(WebBundle::Unconfigured),
            Request::new(Body::empty()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(body(response).await.contains("CHRO_WEB_BUNDLE"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bundle_cannot_serve_a_symlink_outside_its_root() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("web");
        std::fs::create_dir(&root).unwrap();
        let secret = directory.path().join("secret");
        std::fs::write(&secret, "private").unwrap();
        std::os::unix::fs::symlink(secret, root.join("leak")).unwrap();
        write_stamp(&root, server_contract::WEB_PROTOCOL);
        let bundle = WebBundle::at(root);
        assert!(matches!(bundle, WebBundle::Ready(_)));
        let response = serve_fallback(
            Extension(bundle),
            Request::builder().uri("/leak").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
