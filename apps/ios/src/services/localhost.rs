//! Read-only preview of the single development server shared by the desktop.
use super::Client;
use crate::api::ApiError;
use crate::bridge::web::{NavigationAction, WebRequest, WebResponse};
use mobile_link::client::{RawRequest, RawResponse};
use mobile_link::routes::LOCALHOST_PREVIEW;
use serde::Deserialize;

pub const SCHEME: &str = "chro-localhost";
pub const ROOT: &str = "chro-localhost://preview/";

// Keep page loads on the scheme, including scripts, styles and fetches.
// No frames, form submissions, external base URL or WebSockets.
const HEAD: &str = r#"<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src chro-localhost: 'unsafe-inline'; style-src chro-localhost: 'unsafe-inline'; img-src chro-localhost: data: blob:; font-src chro-localhost: data:; media-src chro-localhost: blob:; connect-src chro-localhost:; base-uri 'none'; form-action 'none'">"#;

#[derive(Deserialize)]
pub struct Selection {
    pub port: Option<u16>,
}

pub async fn selection(client: &Client) -> Result<Selection, ApiError> {
    client
        .json(RawRequest::route(&LOCALHOST_PREVIEW, &[]))
        .await
}

pub fn allow_navigation(action: &NavigationAction) -> bool {
    action.main_frame == Some(true) && action.url.split('#').next() == Some(ROOT)
}

fn target(request: &WebRequest) -> Option<String> {
    if request.method != "GET" {
        return None;
    }
    let rest = request.url.strip_prefix(ROOT)?.split('#').next()?;
    if rest.starts_with('/') || rest.contains('\\') {
        return None;
    }
    Some(format!("/{rest}"))
}

pub async fn resource(client: &Client, port: u16, request: WebRequest) -> WebResponse {
    let Some(path) = target(&request) else {
        return WebResponse::text(403, "Preview request blocked");
    };
    let call = RawRequest::route(&LOCALHOST_PREVIEW, &[])
        .query("port", port.to_string())
        .query("target", &path);
    let (mime, data) = match client.send(call).await {
        Ok(RawResponse::Binary {
            status: 200,
            content_type,
            data,
        }) => (content_type, data),
        Ok(RawResponse::Text {
            status: 200,
            content_type,
            text,
        }) => (content_type, text.into_bytes()),
        Ok(RawResponse::Json { status: 200, body }) => {
            ("application/json".into(), body.to_string().into_bytes())
        }
        _ => {
            return WebResponse::text(
                502,
                "Cannot load preview. Check the desktop server and reload.",
            )
        }
    };
    render_resource(&path, mime, data)
}

fn render_resource(path: &str, mime: String, data: Vec<u8>) -> WebResponse {
    if mime
        .split(';')
        .next()
        .is_some_and(|m| m.trim().eq_ignore_ascii_case("text/html"))
    {
        let mut body = HEAD.as_bytes().to_vec();
        body.extend_from_slice(&data);
        WebResponse::ok("text/html; charset=utf-8", body)
    } else if path == "/" {
        WebResponse::text(415, "The development server must serve HTML at /.")
    } else {
        WebResponse::ok(mime, data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::checkout::testing::{client, desk, reply};
    use serde_json::json;

    fn get(url: &str) -> WebRequest {
        WebRequest {
            method: "GET".into(),
            url: url.into(),
        }
    }

    #[test]
    fn only_the_preview_root_can_navigate_and_only_get_can_load_assets() {
        let mut action = NavigationAction {
            url: ROOT.into(),
            main_frame: Some(true),
        };
        assert!(allow_navigation(&action));
        for frame in [None, Some(false)] {
            action.main_frame = frame;
            assert!(!allow_navigation(&action));
        }
        action.main_frame = Some(true);
        for url in [
            "https://example.org/",
            "chro-localhost://preview@host/",
            "chro-localhost://preview:80/",
            "chro-localhost://preview//host",
            "chro-preview://shell/",
        ] {
            action.url = url.into();
            assert!(!allow_navigation(&action));
            assert!(target(&get(url)).is_none());
        }
        assert!(target(&WebRequest {
            method: "POST".into(),
            ..get(ROOT)
        })
        .is_none());
    }

    #[test]
    fn policy_precedes_page_scripts_and_non_html_cannot_replace_the_document() {
        let page = b"<script>run()</script>";
        let response = render_resource("/", "Text/HTML; charset=utf-8".into(), page.to_vec());
        assert!(response.body.starts_with(HEAD.as_bytes()));
        assert!(response.body.ends_with(page));
        assert_eq!(
            render_resource("/", "image/svg+xml".into(), vec![]).status,
            415
        );
        let image = render_resource("/a.png", "image/png".into(), vec![0, 255]);
        assert_eq!(image.body, [0, 255]);
    }

    #[tokio::test(start_paused = true)]
    async fn selected_port_and_subresource_query_travel_over_the_link() {
        let desk = desk(
            |method, path, query, _| {
                assert_eq!((method, path), ("GET", "/rpc/localhost-preview"));
                if query.get("target").is_none() {
                    return reply(200, json!({"port": 5173}));
                }
                assert_eq!(query["port"], "5173");
                assert_eq!(query["target"], "/data?a=1&b=2");
                reply(200, json!([1]))
            },
            |_, _| vec![],
        );
        let client = client(&desk);
        let port = selection(&client).await.unwrap().port.unwrap();
        let result = resource(&client, port, get(&format!("{ROOT}data?a=1&b=2#x"))).await;
        assert_eq!(result.body, b"[1]");
        client.link().stop();
    }
}
