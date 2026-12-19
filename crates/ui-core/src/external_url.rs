//! The external link policy: the one gate every URL passes before a host
//! hands it to the operating system or the browser. Renderer content cannot
//! dispatch arbitrary custom schemes or credential-bearing URLs through it.

use url::Url;

const MAX_URL_BYTES: usize = 8 * 1024;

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
