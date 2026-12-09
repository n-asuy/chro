//! The custom protocol that serves backend binary resources to a document.
//! The host attaches the backend credential; document JavaScript never sees it.

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn bearer_binary_response(
    target: Option<reqwest::Url>,
    authorization: &str,
    headers: &wry::http::HeaderMap,
) -> wry::http::Response<Vec<u8>> {
    let result = (|| {
        let target = target?;
        let client = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .ok()?;
        let mut request = client.get(target).header("authorization", authorization);
        if let Some(range) = headers.get("range") {
            request = request.header("range", range.as_bytes());
        }
        let response = request.send().ok()?;
        let mut builder = wry::http::Response::builder()
            .status(response.status().as_u16())
            .header("Access-Control-Allow-Origin", "*");
        for name in ["content-type", "content-range", "accept-ranges"] {
            if let Some(value) = response.headers().get(name) {
                builder = builder.header(name, value.as_bytes());
            }
        }
        builder.body(response.bytes().ok()?.to_vec()).ok()
    })();
    result.unwrap_or_else(|| {
        wry::http::Response::builder()
            .status(403)
            .body(Vec::new())
            .expect("static response")
    })
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(super) fn editor_binary_request_url(base: &str, request: &str) -> Option<reqwest::Url> {
    let requested = reqwest::Url::parse(request).ok()?;
    if !((requested.scheme() == "chro-file" && requested.host_str() == Some("localhost"))
        || (requested.scheme() == "http" && requested.host_str() == Some("chro-file.localhost")))
        || requested.path() != "/"
    {
        return None;
    }
    let pairs = requested.query_pairs().collect::<Vec<_>>();
    if pairs.len() != 1 || pairs[0].0 != "relative_path" {
        return None;
    }
    let mut url = reqwest::Url::parse(base).ok()?;
    if !url.path().ends_with("/binary-file") {
        return None;
    }
    url.query_pairs_mut()
        .clear()
        .append_pair("relative_path", &pairs[0].1);
    Some(url)
}

#[cfg(test)]
mod binary_resource_tests {
    #[test]
    fn native_embed_requests_keep_the_bearer_route_and_only_replace_the_file() {
        let base = "http://localhost:42/rpc/projects/id/binary-file?relative_path=/doc.md";
        let url = super::editor_binary_request_url(
            base,
            "chro-file://localhost/?relative_path=%2Fimage.png",
        )
        .unwrap();
        assert_eq!(url.path(), "/rpc/projects/id/binary-file");
        assert_eq!(url.query_pairs().next().unwrap().1, "/image.png");
        for request in [
            "https://other/",
            "chro-file://other/?relative_path=/secret",
            "chro-file://localhost/rpc/ui-state?relative_path=x",
            "chro-file://localhost/?relative_path=x&root=/",
        ] {
            assert!(super::editor_binary_request_url(base, request).is_none());
        }
    }
}
