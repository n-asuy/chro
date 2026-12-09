//! Text that may reach a diagnostic report: panic payloads made readable and
//! credentials removed. The host removes its own local paths as well.

/// The message a panic carried, or a fixed fallback.
pub fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "Unknown error".into()
    }
}

/// `input` without credential values: bearer tokens, credential query and
/// JSON fields, and tokens with known secret prefixes. This favors
/// over-redaction; a support trace never needs the value of a credential.
pub fn redact_credentials(input: &str) -> String {
    let mut output = input.to_owned();
    for marker in [
        "Bearer ",
        "bearer ",
        "token=",
        "access_token=",
        "api_key=",
        "apikey=",
        "password=",
        "secret=",
        "signature=",
        "\"token\":\"",
        "\"access_token\":\"",
        "\"api_key\":\"",
        "\"password\":\"",
        "\"secret\":\"",
    ] {
        output = redact_values_after(&output, marker);
    }
    for prefix in ["github_pat_", "ghp_", "sk-", "xoxb-", "xoxp-"] {
        output = redact_prefixed_tokens(&output, prefix);
    }
    output
}

fn redact_values_after(input: &str, marker: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut remaining = input;
    while let Some(index) = remaining.find(marker) {
        let value = &remaining[index + marker.len()..];
        output.push_str(&remaining[..index + marker.len()]);
        output.push_str("<redacted>");
        let redacted_len = value
            .find(|character: char| {
                character.is_whitespace() || matches!(character, '&' | '"' | '\'' | ',' | '}' | ']')
            })
            .unwrap_or(value.len());
        remaining = &value[redacted_len..];
    }
    output.push_str(remaining);
    output
}

fn redact_prefixed_tokens(input: &str, prefix: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut remaining = input;
    while let Some(index) = remaining.find(prefix) {
        output.push_str(&remaining[..index]);
        output.push_str("<redacted>");
        let token = &remaining[index..];
        let token_len = token
            .find(|character: char| {
                character.is_whitespace()
                    || matches!(character, '&' | '"' | '\'' | ',' | ')' | '}' | ']')
            })
            .unwrap_or(token.len());
        remaining = &token[token_len..];
    }
    output.push_str(remaining);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_payloads_have_a_stable_human_readable_fallback() {
        assert_eq!(panic_message(&"boom"), "boom");
        assert_eq!(panic_message(&"owned".to_string()), "owned");
        assert_eq!(panic_message(&42_u32), "Unknown error");
    }

    #[test]
    fn credentials_in_queries_headers_json_and_known_token_formats_are_removed() {
        let input = "token=abc123&next=1 Authorization: Bearer local-secret \
            {\"api_key\":\"sk-live-secret\"} github_pat_abcdef ghp_123 xoxb-token";
        let redacted = redact_credentials(input);
        assert!(redacted.contains("token=<redacted>&next=1"));
        assert!(redacted.contains("Bearer <redacted>"));
        for secret in [
            "abc123",
            "local-secret",
            "sk-live-secret",
            "github_pat_abcdef",
            "ghp_123",
            "xoxb-token",
        ] {
            assert!(!redacted.contains(secret), "{secret} survived");
        }
    }
}
