use crate::*;
use chacha20poly1305::{
    aead::{Aead, Payload},
    ChaCha20Poly1305, KeyInit,
};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
#[cfg(feature = "legacy")]
use xsalsa20poly1305::XSalsa20Poly1305;

pub const PROTOCOL: &str = "chro-mobile-e2ee";
/// The phone sends only v4, with an implicit nonce and a 16-byte tag.
pub const FRAME_OVERHEAD: usize = 16;

/// The phone initiates v4. Only the desktop needs the older wire formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Version {
    #[cfg(feature = "legacy")]
    V2 = 2,
    #[cfg(feature = "legacy")]
    V3 = 3,
    V4 = 4,
}

impl Version {
    pub const fn number(self) -> u8 {
        self as u8
    }

    pub fn parse(number: u64) -> Option<Self> {
        match number {
            #[cfg(feature = "legacy")]
            2 => Some(Self::V2),
            #[cfg(feature = "legacy")]
            3 => Some(Self::V3),
            4 => Some(Self::V4),
            _ => None,
        }
    }

    pub const fn has_ephemeral(self) -> bool {
        self.number() >= 3
    }

    pub(crate) fn shared_input(self, raw: [u8; 32]) -> [u8; 32] {
        match self {
            Self::V4 => raw,
            #[cfg(feature = "legacy")]
            Self::V2 | Self::V3 => {
                use salsa20::cipher::consts::U10;
                salsa20::hsalsa::<U10>((&raw).into(), &Default::default()).into()
            }
        }
    }

    pub const fn transcript_domain(self) -> &'static str {
        match self {
            #[cfg(feature = "legacy")]
            Version::V2 => "chro-mobile-e2ee/v2/transcript",
            #[cfg(feature = "legacy")]
            Version::V3 => "chro-mobile-e2ee/v3/transcript",
            Version::V4 => "chro-mobile-e2ee/v4/transcript",
        }
    }

    pub const fn salt_label(self) -> &'static str {
        match self {
            #[cfg(feature = "legacy")]
            Version::V2 => "chro-mobile-e2ee/v2/salt\0",
            #[cfg(feature = "legacy")]
            Version::V3 => "chro-mobile-e2ee/v3/salt\0",
            Version::V4 => "chro-mobile-e2ee/v4/salt\0",
        }
    }

    pub const fn session_label(self) -> &'static str {
        match self {
            #[cfg(feature = "legacy")]
            Version::V2 => "chro-mobile-e2ee/v2/session\0",
            #[cfg(feature = "legacy")]
            Version::V3 => "chro-mobile-e2ee/v3/session\0",
            Version::V4 => "chro-mobile-e2ee/v4/session\0",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Text = 0,
    Binary = 1,
}
impl TryFrom<u8> for Kind {
    type Error = Error;
    fn try_from(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Text),
            1 => Ok(Self::Binary),
            _ => Err(Error::Invalid("kind")),
        }
    }
}
#[derive(Clone)]
pub struct SessionKeys {
    pub version: Version,
    pub mobile_to_desktop: [u8; 32],
    pub desktop_to_mobile: [u8; 32],
    pub session_id: [u8; 32],
    pub transcript_hash: [u8; 32],
}
impl SessionKeys {
    /// The keys of a session whose Diffie-Hellman input is `shared`: v2's
    /// single shared key, or v3/v4's static then ephemeral shared keys.
    pub fn derive(
        version: Version,
        shared: &[u8],
        cn: &[u8; 32],
        dn: &[u8; 32],
        transcript: &[u8],
    ) -> Self {
        let th: [u8; 32] = Sha256::digest(transcript).into();
        let mut salt = Sha256::new();
        salt.update(version.salt_label());
        salt.update(cn);
        salt.update(dn);
        let salt = salt.finalize();
        let info = [version.session_label().as_bytes(), &th].concat();
        let mut out = [0; 96];
        Hkdf::<Sha256>::new(Some(&salt), shared)
            .expand(&info, &mut out)
            .expect("fixed HKDF size");
        Self {
            version,
            mobile_to_desktop: out[..32].try_into().unwrap(),
            desktop_to_mobile: out[32..64].try_into().unwrap(),
            session_id: out[64..].try_into().unwrap(),
            transcript_hash: th,
        }
    }
    fn key(&self, d: u8) -> Result<&[u8; 32]> {
        match d {
            0 => Ok(&self.mobile_to_desktop),
            1 => Ok(&self.desktop_to_mobile),
            _ => Err(Error::Invalid("direction")),
        }
    }
    pub fn seal_at(&self, d: u8, k: Kind, c: u64, p: &[u8]) -> Result<Vec<u8>> {
        let key = self.key(d)?;
        let binding = header(&self.session_id, d, k, c);
        match self.version {
            Version::V4 => ChaCha20Poly1305::new(key.into())
                .encrypt(
                    &frame_nonce(d, k, c).into(),
                    Payload {
                        msg: p,
                        aad: &binding,
                    },
                )
                .map_err(|_| Error::Invalid("encryption")),
            #[cfg(feature = "legacy")]
            Version::V2 | Version::V3 => {
                let n = nonce(self.version, &self.session_id, d, k, c);
                let plain = [binding.as_slice(), p].concat();
                let cipher = XSalsa20Poly1305::new(key.into())
                    .encrypt((&n).into(), plain.as_slice())
                    .map_err(|_| Error::Invalid("encryption"))?;
                Ok([n.to_vec(), cipher].concat())
            }
        }
    }

    pub fn open_at(&self, d: u8, k: Kind, c: u64, f: &[u8]) -> Result<Vec<u8>> {
        let key = self.key(d)?;
        let binding = header(&self.session_id, d, k, c);
        match self.version {
            Version::V4 => ChaCha20Poly1305::new(key.into())
                .decrypt(
                    &frame_nonce(d, k, c).into(),
                    Payload {
                        msg: f,
                        aad: &binding,
                    },
                )
                .map_err(|_| Error::Invalid("ciphertext")),
            #[cfg(feature = "legacy")]
            Version::V2 | Version::V3 => {
                let n = nonce(self.version, &self.session_id, d, k, c);
                let cipher = f
                    .strip_prefix(n.as_slice())
                    .ok_or(Error::Invalid("nonce"))?;
                let p = XSalsa20Poly1305::new(key.into())
                    .decrypt((&n).into(), cipher)
                    .map_err(|_| Error::Invalid("ciphertext"))?;
                p.strip_prefix(binding.as_slice())
                    .map(Vec::from)
                    .ok_or(Error::Invalid("header"))
            }
        }
    }
}

fn frame_nonce(d: u8, k: Kind, c: u64) -> [u8; 12] {
    let mut n = [0; 12];
    n[..4].copy_from_slice(&[Version::V4.number(), d, k as u8, 0]);
    n[4..].copy_from_slice(&c.to_be_bytes());
    n
}

/// Explicit nonce of the legacy frame format.
#[cfg(feature = "legacy")]
pub fn nonce(version: Version, s: &[u8; 32], d: u8, k: Kind, c: u64) -> [u8; 24] {
    let mut n = [0; 24];
    n[..12].copy_from_slice(&s[..12]);
    n[12..16].copy_from_slice(&[version.number(), d, k as u8, 0]);
    n[16..].copy_from_slice(&c.to_be_bytes());
    n
}
fn header(s: &[u8; 32], d: u8, k: Kind, c: u64) -> Vec<u8> {
    [s.as_slice(), &[d, k as u8], &c.to_be_bytes()].concat()
}
/// Direction byte of frames the phone sends.
const MOBILE_TO_DESKTOP: u8 = 0;
/// Direction byte of frames the desktop sends.
const DESKTOP_TO_MOBILE: u8 = 1;
/// One side's frame counters. Only the exact expected counter opens, and it
/// advances only when a frame opens, which rejects replays, gaps, reflected
/// frames and kind confusion; sealing consumes one counter per frame, so frames
/// must reach the socket in the order they were sealed.
pub struct Framer {
    keys: SessionKeys,
    rx_direction: u8,
    tx_direction: u8,
    rx: u64,
    tx: u64,
}
/// Counters only: the keys stay out of logs.
impl std::fmt::Debug for Framer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Framer")
            .field("rx", &self.rx)
            .field("tx", &self.tx)
            .finish_non_exhaustive()
    }
}
impl Framer {
    /// The desktop's side: opens the phone's frames, seals its own.
    pub fn responder(keys: SessionKeys) -> Self {
        Self::new(keys, MOBILE_TO_DESKTOP, DESKTOP_TO_MOBILE)
    }
    /// The phone's side: opens the desktop's frames, seals its own.
    pub fn initiator(keys: SessionKeys) -> Self {
        Self::new(keys, DESKTOP_TO_MOBILE, MOBILE_TO_DESKTOP)
    }
    fn new(keys: SessionKeys, rx_direction: u8, tx_direction: u8) -> Self {
        Self {
            keys,
            rx_direction,
            tx_direction,
            rx: 0,
            tx: 0,
        }
    }
    pub fn open(&mut self, k: Kind, f: &[u8]) -> Result<Vec<u8>> {
        let next = self
            .rx
            .checked_add(1)
            .ok_or(Error::Invalid("counter exhausted"))?;
        let p = self.keys.open_at(self.rx_direction, k, self.rx, f)?;
        self.rx = next;
        Ok(p)
    }
    pub fn seal(&mut self, k: Kind, p: &[u8]) -> Result<Vec<u8>> {
        let next = self
            .tx
            .checked_add(1)
            .ok_or(Error::Invalid("counter exhausted"))?;
        let f = self.keys.seal_at(self.tx_direction, k, self.tx, p)?;
        self.tx = next;
        Ok(f)
    }
    pub fn transcript_hash(&self) -> [u8; 32] {
        self.keys.transcript_hash
    }
    pub fn version(&self) -> Version {
        self.keys.version
    }
}
/// The bytes both sides hash into the session keys: every value of the hello
/// and the ready, length-prefixed. `de` is the desktop's ephemeral key, which
/// v3 and v4 require.
pub fn transcript(
    version: Version,
    ctx: &Context,
    cp: &[u8; 32],
    cn: &[u8; 32],
    dp: &[u8; 32],
    de: Option<&[u8; 32]>,
    dn: &[u8; 32],
) -> Vec<u8> {
    assert_eq!(
        de.is_some(),
        version.has_ephemeral(),
        "unexpected desktop ephemeral key presence"
    );
    fn field(out: &mut Vec<u8>, name: &str, v: &[u8]) {
        out.extend((name.len() as u32).to_be_bytes());
        out.extend(name.as_bytes());
        out.extend((v.len() as u32).to_be_bytes());
        out.extend(v);
    }
    let mut out = Vec::new();
    field(&mut out, "domain", version.transcript_domain().as_bytes());
    let kinds = [
        2u32.to_be_bytes().as_slice(),
        &4u32.to_be_bytes(),
        b"text",
        &6u32.to_be_bytes(),
        b"binary",
    ]
    .concat();
    for (prefix, typ, pk, n) in [
        ("mobile-to-desktop", "e2ee_hello", cp, cn),
        ("desktop-to-mobile", "e2ee_ready", dp, dn),
    ] {
        let mut add = |suffix: &str, v: &[u8]| field(&mut out, &format!("{prefix}.{suffix}"), v);
        add("type", typ.as_bytes());
        add("version", &u32::from(version.number()).to_be_bytes());
        if prefix == "mobile-to-desktop" {
            add("client-public-key", pk);
            add("client-nonce", n);
            add("capabilities.framing", &[0, 0, 0, 1, 0, 0, 0, 2]);
            add("capabilities.payload-kinds", &kinds);
        } else {
            add("desktop-public-key", pk);
            if let Some(de) = de {
                add("desktop-ephemeral-key", de);
            }
            add("client-nonce-echo", cn);
            add("desktop-nonce", n);
            add("selection.framing", &2u32.to_be_bytes());
            add("selection.payload-kinds", &kinds);
        }
        for (key, v) in [
            ("protocol", PROTOCOL),
            ("initiator", "mobile"),
            ("responder", "desktop"),
            ("transport", ctx.transport()),
            ("relay-host-id", ctx.relay_host_id().unwrap_or("")),
        ] {
            add(&format!("context.{key}"), v.as_bytes());
        }
    }
    out
}
