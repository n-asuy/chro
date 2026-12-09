//! The phone's reading of a pairing code: `chro://pair?code=<base64url(JSON)>`
//! (offer v2). Tolerant where scanning and pasting need it (standard or
//! URL-safe base64, padding, key order, unknown keys, case of the scheme) and
//! strict everywhere else.
use crate::*;
use base64::{
    alphabet,
    engine::{
        general_purpose::URL_SAFE_NO_PAD, DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig,
    },
    Engine,
};
use serde_json::{json, Map, Value};
use std::fmt;

pub const OFFER_SCHEME: &str = "chro";
pub const MAX_OFFER_CODE_LENGTH: usize = 128 * 1024;
pub const DEFAULT_MOBILE_PORT: u16 = 6768;

/// Where the text came from: the camera accepts only the full `chro://pair`
/// URL, the paste field also the bare code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeSource {
    Camera,
    Paste,
}

/// The text is not a chro pairing code; the UI words it by source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a chro pairing code")]
pub struct NotAPairingCode(pub CodeSource);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfferScope {
    Mobile,
    Runtime,
}

/// `ws://host:port` or `wss://host:port`; the host is lowercase and an IPv6
/// address keeps its brackets.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Endpoint {
    pub secure: bool,
    pub host: String,
    pub port: u16,
}

impl Endpoint {
    /// Parses `ws://host[:port][/]` (no user info, path, query or fragment);
    /// a missing port becomes 6768 (ws) or 443 (wss).
    pub fn parse(text: &str) -> Option<Self> {
        let (scheme, rest) = text.split_once("://")?;
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "ws" => false,
            "wss" => true,
            _ => return None,
        };
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(authority_end);
        if !(tail.is_empty() || tail == "/") || authority.contains('@') {
            return None;
        }
        let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
            let (address, after) = inner.split_once(']')?;
            address.parse::<std::net::Ipv6Addr>().ok()?;
            (format!("[{address}]"), after)
        } else {
            match authority.find(':') {
                Some(i) => (authority[..i].to_owned(), &authority[i..]),
                None => (authority.to_owned(), ""),
            }
        };
        if host.is_empty() || host.chars().any(char::is_whitespace) {
            return None;
        }
        let port = match port {
            "" => {
                if secure {
                    443
                } else {
                    DEFAULT_MOBILE_PORT
                }
            }
            p => p
                .strip_prefix(':')?
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)?,
        };
        Some(Self {
            secure,
            host: host.to_ascii_lowercase(),
            port,
        })
    }

    /// `host:port` for a TCP connection (IPv6 without brackets).
    pub fn socket_host(&self) -> &str {
        self.host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(&self.host)
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = if self.secure { "wss" } else { "ws" };
        write!(f, "{scheme}://{}:{}", self.host, self.port)
    }
}

/// A scanned or pasted pairing offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub endpoint: Endpoint,
    /// The QR ticket; replaced by the phone's own token after the ticket exchange.
    pub device_token: String,
    /// The host's X25519 public key: the only trust anchor of the pairing.
    pub public_key: [u8; 32],
    pub paired_device_id: Option<String>,
    pub scope: Option<OfferScope>,
}

impl Offer {
    pub fn decode(text: &str, source: CodeSource) -> std::result::Result<Self, NotAPairingCode> {
        let rejected = NotAPairingCode(source);
        let trimmed = text.trim();
        let code = match code_from_url(trimmed) {
            UrlCode::Code(code) => code,
            UrlCode::Invalid => return Err(rejected),
            UrlCode::NotAUrl if source == CodeSource::Paste => trimmed.to_owned(),
            UrlCode::NotAUrl => return Err(rejected),
        };
        decode_code(&code)
            .and_then(|json| parse(&json))
            .ok_or(rejected)
    }

    pub fn public_key_b64(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.public_key)
    }

    /// The URL a desktop shows: base64url of the JSON, without padding.
    pub fn pairing_url(&self) -> String {
        let mut object = Map::new();
        object.insert("v".into(), json!(2));
        object.insert("endpoint".into(), json!(self.endpoint.to_string()));
        object.insert("deviceToken".into(), json!(self.device_token));
        object.insert("publicKeyB64".into(), json!(self.public_key_b64()));
        if let Some(id) = &self.paired_device_id {
            object.insert("pairedDeviceId".into(), json!(id));
        }
        if let Some(scope) = self.scope {
            let scope = match scope {
                OfferScope::Mobile => "mobile",
                OfferScope::Runtime => "runtime",
            };
            object.insert("scope".into(), json!(scope));
        }
        let json = serde_json::to_vec(&object).expect("an offer always serializes");
        format!(
            "{OFFER_SCHEME}://pair?code={}",
            URL_SAFE_NO_PAD.encode(json)
        )
    }
}

enum UrlCode {
    Code(String),
    NotAUrl,
    Invalid,
}

/// The code of a `chro://pair` URL: its `code` query value, else its fragment.
fn code_from_url(text: &str) -> UrlCode {
    let prefix = format!("{OFFER_SCHEME}://");
    let Some(head) = text.get(..prefix.len()) else {
        return UrlCode::NotAUrl;
    };
    if !head.eq_ignore_ascii_case(&prefix) {
        return UrlCode::NotAUrl;
    }
    let rest = &text[prefix.len()..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if !rest[..authority_end].eq_ignore_ascii_case("pair") {
        return UrlCode::Invalid;
    }
    let after = &rest[authority_end..];
    let path_end = after.find(['?', '#']).unwrap_or(after.len());
    if !matches!(&after[..path_end], "" | "/") {
        return UrlCode::Invalid;
    }
    let tail = &after[path_end..];
    let (query, fragment) = match tail.strip_prefix('?') {
        Some(body) => match body.split_once('#') {
            Some((q, f)) => (q, Some(f)),
            None => (body, None),
        },
        None => ("", tail.strip_prefix('#')),
    };
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        if name != "code" {
            continue;
        }
        // `+` stays `+`: it is a base64 symbol here, not a form-encoded space.
        return match percent_decode(value) {
            Some(v) if !v.is_empty() => UrlCode::Code(v),
            _ => UrlCode::Invalid,
        };
    }
    match fragment.filter(|f| !f.is_empty()).map(percent_decode) {
        Some(Some(v)) => UrlCode::Code(v),
        _ => UrlCode::Invalid,
    }
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Standard or URL-safe base64 (the two alphabets may even mix), up to two `=`.
fn decode_code(code: &str) -> Option<Vec<u8>> {
    if !(1..=MAX_OFFER_CODE_LENGTH).contains(&code.len()) {
        return None;
    }
    let symbols = code.trim_end_matches('=');
    if symbols.is_empty() || code.len() - symbols.len() > 2 {
        return None;
    }
    if !symbols
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_'))
        || symbols.len() % 4 == 1
    {
        return None;
    }
    let normalized: String = symbols
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_padding_mode(DecodePaddingMode::RequireNone)
            .with_decode_allow_trailing_bits(true),
    );
    LENIENT.decode(normalized).ok()
}

fn parse(json: &[u8]) -> Option<Offer> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let object = v.as_object()?;
    if !matches!(object.get("v"), Some(Value::Number(n)) if n.as_f64() == Some(2.0)) {
        return None;
    }
    let string = |key: &str, max: usize| {
        object
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| (1..=max).contains(&s.chars().count()))
    };
    let endpoint = Endpoint::parse(string("endpoint", 16384)?)?;
    let device_token = string("deviceToken", 65536)?.to_owned();
    let public_key = b32(object.get("publicKeyB64")?.as_str()?).ok()?;
    let paired_device_id = match object.get("pairedDeviceId") {
        None => None,
        Some(_) => Some(string("pairedDeviceId", 128)?.to_owned()),
    };
    let scope = match object.get("scope") {
        None => None,
        Some(Value::String(s)) if s == "mobile" => Some(OfferScope::Mobile),
        Some(Value::String(s)) if s == "runtime" => Some(OfferScope::Runtime),
        Some(_) => return None,
    };
    // A relay section is never valid on a runtime-scoped offer.
    if scope == Some(OfferScope::Runtime) && object.contains_key("relay") {
        return None;
    }
    Some(Offer {
        endpoint,
        device_token,
        public_key,
        paired_device_id,
        scope,
    })
}
