"""Generate the chro mobile E2EE v3 test vectors (forward-secret handshake).

Run: uv run --with pynacl python gen_v3_vectors.py <out.json>
v3 differs from v2 (gen_vectors.py) in one respect: the desktop answers with a
fresh ephemeral key next to its pinned static key, and the session keys come
from both Diffie-Hellman results, beforenm(desktop static, phone ephemeral) and
beforenm(desktop ephemeral, phone ephemeral), so recorded sessions stay sealed
when the desktop's static key leaks later. Labels, the nonce's version byte and
the transcript carry the version. Every value is derived here with libsodium
(PyNaCl) and stdlib HMAC/SHA-256, so the Rust implementation in
crates/mobile-link must reproduce it byte for byte.
"""
import base64, hashlib, hmac, json, struct, sys
from nacl.bindings import crypto_box_beforenm, crypto_scalarmult_base, crypto_secretbox

PROTOCOL = "chro-mobile-e2ee"
VERSION = 3
TRANSCRIPT_DOMAIN = b"chro-mobile-e2ee/v3/transcript"
SALT_LABEL = b"chro-mobile-e2ee/v3/salt\0"
SESSION_LABEL = b"chro-mobile-e2ee/v3/session\0"

u32 = lambda n: struct.pack(">I", n)
utf8 = lambda s: s.encode("utf-8")
def str_list(v): return u32(len(v)) + b"".join(u32(len(utf8(x))) + utf8(x) for x in v)
def num_list(v): return u32(len(v)) + b"".join(u32(x) for x in v)

def transcript(ctx, client_pk, client_nonce, desktop_pk, desktop_ephemeral, desktop_nonce):
    rid = ctx.get("relayHostId", "")
    context = lambda prefix: [(f"{prefix}.context.{k}", utf8(v)) for k, v in
        [("protocol", ctx["protocol"]), ("initiator", "mobile"), ("responder", "desktop"), ("transport", ctx["transport"]), ("relay-host-id", rid)]]
    fields = [("domain", TRANSCRIPT_DOMAIN),
        ("mobile-to-desktop.type", utf8("e2ee_hello")), ("mobile-to-desktop.version", u32(VERSION)),
        ("mobile-to-desktop.client-public-key", client_pk), ("mobile-to-desktop.client-nonce", client_nonce),
        ("mobile-to-desktop.capabilities.framing", num_list([2])),
        ("mobile-to-desktop.capabilities.payload-kinds", str_list(["text", "binary"]))]
    fields += context("mobile-to-desktop")
    fields += [("desktop-to-mobile.type", utf8("e2ee_ready")), ("desktop-to-mobile.version", u32(VERSION)),
        ("desktop-to-mobile.desktop-public-key", desktop_pk), ("desktop-to-mobile.desktop-ephemeral-key", desktop_ephemeral),
        ("desktop-to-mobile.client-nonce-echo", client_nonce),
        ("desktop-to-mobile.desktop-nonce", desktop_nonce), ("desktop-to-mobile.selection.framing", u32(2)),
        ("desktop-to-mobile.selection.payload-kinds", str_list(["text", "binary"]))]
    fields += context("desktop-to-mobile")
    return b"".join(u32(len(utf8(n))) + utf8(n) + u32(len(v)) + v for n, v in fields)

def schedule(ikm, client_nonce, desktop_nonce, th):
    salt = hashlib.sha256(SALT_LABEL + client_nonce + desktop_nonce).digest()
    prk = hmac.new(salt, ikm, hashlib.sha256).digest()
    okm, t = b"", b""
    for i in range(1, 4):
        t = hmac.new(prk, t + SESSION_LABEL + th + bytes([i]), hashlib.sha256).digest()
        okm += t
    return okm[0:32], okm[32:64], okm[64:96]

def nonce(session_id, direction, kind, counter):
    return session_id[:12] + bytes([VERSION, direction, kind, 0]) + struct.pack(">Q", counter)

def frame(key, session_id, direction, kind, counter, payload):
    n = nonce(session_id, direction, kind, counter)
    header = session_id + bytes([direction, kind]) + struct.pack(">Q", counter)
    return n + crypto_secretbox(header + payload, n, key)

hx = lambda b: b.hex()
b64 = lambda b: base64.b64encode(b).decode()
compact = lambda v: json.dumps(v, separators=(",", ":")).encode()
out = {"version": VERSION, "labels": {"protocol": PROTOCOL, "transcriptDomain": TRANSCRIPT_DOMAIN.decode(),
    "salt": SALT_LABEL.decode(), "session": SESSION_LABEL.decode()}}

# Real X25519 keys: the phone's ephemeral, the desktop's static (pinned by the QR) and ephemeral.
client_sk, static_sk, ephemeral_sk = bytes(range(1, 33)), bytes(range(33, 65)), bytes(range(65, 97))
client_pk, static_pk, ephemeral_pk = (crypto_scalarmult_base(k) for k in (client_sk, static_sk, ephemeral_sk))
es = crypto_box_beforenm(static_pk, client_sk)
ee = crypto_box_beforenm(ephemeral_pk, client_sk)
assert es == crypto_box_beforenm(client_pk, static_sk)
assert ee == crypto_box_beforenm(client_pk, ephemeral_sk)
cn, dn = bytes([2]) * 32, bytes([4]) * 32
ctx = {"protocol": PROTOCOL, "initiator": "mobile", "responder": "desktop", "transport": "direct"}
tr = transcript(ctx, client_pk, cn, static_pk, ephemeral_pk, dn)
th = hashlib.sha256(tr).digest()
m2d, d2m, sid = schedule(es + ee, cn, dn, th)
caps = {"framing": [2], "payloadKinds": ["text", "binary"]}
hello = compact({"type": "e2ee_hello", "v": VERSION, "clientPublicKeyB64": b64(client_pk), "clientNonceB64": b64(cn),
    "capabilities": caps, "context": ctx})
ready = compact({"type": "e2ee_ready", "v": VERSION, "desktopPublicKeyB64": b64(static_pk), "desktopEphemeralKeyB64": b64(ephemeral_pk),
    "clientNonceB64": b64(cn), "desktopNonceB64": b64(dn), "selection": {"framing": 2, "payloadKinds": ["text", "binary"]}, "context": ctx})
auth = compact({"type": "e2ee_auth", "v": VERSION, "transcriptHashB64": b64(th), "deviceToken": "a" * 48})
authenticated = compact({"type": "e2ee_authenticated", "v": VERSION, "transcriptHashB64": b64(th)})
binary = bytes(range(16))
out["handshake"] = {"context": ctx,
    "clientSecretKeyHex": hx(client_sk), "clientPublicKeyHex": hx(client_pk),
    "desktopStaticSecretKeyHex": hx(static_sk), "desktopStaticPublicKeyHex": hx(static_pk),
    "desktopEphemeralSecretKeyHex": hx(ephemeral_sk), "desktopEphemeralPublicKeyHex": hx(ephemeral_pk),
    "clientNonceHex": hx(cn), "desktopNonceHex": hx(dn),
    "staticSharedHex": hx(es), "ephemeralSharedHex": hx(ee),
    "helloJson": hello.decode(), "readyJson": ready.decode(),
    "transcriptLength": len(tr), "transcriptHex": hx(tr), "transcriptHashHex": hx(th),
    "mobileToDesktopKeyHex": hx(m2d), "desktopToMobileKeyHex": hx(d2m), "sessionIdHex": hx(sid),
    "frames": [
        {"direction": 0, "kind": 0, "counter": 0, "payloadUtf8": auth.decode(), "frameHex": hx(frame(m2d, sid, 0, 0, 0, auth))},
        {"direction": 1, "kind": 0, "counter": 0, "payloadUtf8": authenticated.decode(), "frameHex": hx(frame(d2m, sid, 1, 0, 0, authenticated))},
        {"direction": 1, "kind": 1, "counter": 1, "payloadHex": hx(binary), "frameHex": hx(frame(d2m, sid, 1, 1, 1, binary))},
    ]}
# Forward secrecy, as the vectors can show it: the static key alone (es) does not open a frame.
static_only = schedule(es, cn, dn, th)
assert static_only[0] != m2d
json.dump(out, open(sys.argv[1], "w"), indent=2)
open(sys.argv[1], "a").write("\n")
print("wrote", sys.argv[1])
