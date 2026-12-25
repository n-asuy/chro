//! The external link policy: the one gate every URL passes before a host
//! hands it to the operating system or the browser. Renderer content cannot
//! dispatch arbitrary custom schemes or credential-bearing URLs through it.

use url::Url;

const MAX_URL_BYTES: usize = 8 * 1024;

/// Ports blocked by the WHATWG Fetch standard (plus port 0, as in WebKit's
/// `portAllowed`). Strictly sorted for binary search.
const BLOCKED_BROWSER_PORTS: &[u16] = &[
    0, 1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101,
    102, 103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135, 137, 139, 143, 161, 179, 389, 427,
    465, 512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990,
    993, 995, 1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667,
    6668, 6669, 6679, 6697, 10080,
];

/// Returns the explicit port if `raw` is an HTTP(S) URL whose port is blocked
/// by the Fetch standard / WebKit (for example 4190, ManageSieve).
pub fn blocked_browser_port(raw: &str) -> Option<u16> {
    let parsed = Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let port = parsed.port()?;
    BLOCKED_BROWSER_PORTS
        .binary_search(&port)
        .is_ok()
        .then_some(port)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalUrl(String);

impl ExternalUrl {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("The external link is empty.".into());
        }
        if raw.len() > MAX_URL_BYTES {
            return Err("The external link is too long.".into());
        }
        if raw
            .chars()
            .any(|character| character.is_ascii_control() || character.is_whitespace())
        {
            return Err("The external link contains whitespace or control characters.".into());
        }
        let parsed = Url::parse(raw).map_err(|_| "The external link is not a valid URL.")?;
        match parsed.scheme() {
            "http" | "https" => {
                if parsed.host_str().is_none() {
                    return Err("The external web link has no host.".into());
                }
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err("Credential-bearing external links are not allowed.".into());
                }
            }
            "mailto" => {
                if parsed.path().is_empty() {
                    return Err("The email link has no recipient.".into());
                }
            }
            "tel" => {
                if parsed.path().is_empty() {
                    return Err("The telephone link has no number.".into());
                }
            }
            _ => {
                return Err(
                    "Only HTTP, HTTPS, email, and telephone links may open externally.".into(),
                )
            }
        }
        // Parsing is the policy gate, but preserve the user's trimmed spelling
        // exactly. The pinned renderer does not append a slash to host-only
        // links before handing them to the operating system.
        Ok(Self(raw.to_owned()))
    }

    /// Whether this is a web page (HTTP or HTTPS), which a browser shows,
    /// rather than an email or telephone link only the system can handle.
    pub fn is_web(&self) -> bool {
        let scheme = self.0.split_once(':').map_or("", |(scheme, _)| scheme);
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_external_links_are_canonical_and_lossless() {
        assert_eq!(
            ExternalUrl::parse(" https://example.com/a?q=1#x ")
                .unwrap()
                .as_str(),
            "https://example.com/a?q=1#x"
        );
        assert_eq!(
            ExternalUrl::parse("mailto:user@example.com")
                .unwrap()
                .as_str(),
            "mailto:user@example.com"
        );
        assert_eq!(
            ExternalUrl::parse("tel:+81-3-1234-5678").unwrap().as_str(),
            "tel:+81-3-1234-5678"
        );
    }

    #[test]
    fn only_http_and_https_links_are_web_pages() {
        for input in ["http://127.0.0.1:14876/", "HTTPS://example.com/"] {
            assert!(ExternalUrl::parse(input).unwrap().is_web(), "{input}");
        }
        for input in ["mailto:user@example.com", "tel:+81-3-1234-5678"] {
            assert!(!ExternalUrl::parse(input).unwrap().is_web(), "{input}");
        }
    }

    #[test]
    fn code_execution_local_file_and_custom_schemes_are_rejected() {
        for input in [
            "javascript:alert(1)",
            "data:text/html,hello",
            "file:///etc/passwd",
            "chro://task/00000000-0000-0000-0000-000000000000",
            "obsidian://open?vault=private",
        ] {
            assert!(ExternalUrl::parse(input).is_err(), "accepted {input}");
        }
    }

    #[test]
    fn blocked_browser_ports_match_fetch_and_webkit() {
        assert_eq!(
            blocked_browser_port("http://127.0.0.1:4190/#diff/0a962246"),
            Some(4190)
        );
        assert_eq!(blocked_browser_port("https://example.test:0/"), Some(0));
        assert_eq!(blocked_browser_port("http://localhost:6679/"), Some(6679));
        assert_eq!(blocked_browser_port("http://localhost:10080/"), Some(10080));
        assert_eq!(blocked_browser_port("http://127.0.0.1:4186/"), None);
        assert_eq!(blocked_browser_port("http://127.0.0.1:4191/"), None);
        assert_eq!(blocked_browser_port("https://example.test/"), None);
        assert_eq!(blocked_browser_port("about:blank"), None);
        assert_eq!(blocked_browser_port("mailto:user@example.com"), None);
        assert!(BLOCKED_BROWSER_PORTS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn malformed_or_credential_bearing_web_links_are_rejected() {
        for input in [
            "https://user:secret@example.com/",
            "https://",
            "https://example.com/a b",
            "https://example.com/\nnext",
            "mailto:",
            "tel:",
        ] {
            assert!(ExternalUrl::parse(input).is_err(), "accepted {input}");
        }
    }
}
