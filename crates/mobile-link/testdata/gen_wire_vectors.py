"""Generate the plaintext test vectors of the chro mobile link (src/wire.rs).

Run: python3 gen_wire_vectors.py <out.json>
The layouts are written here from the protocol description alone (stdlib json,
struct and hashlib), independently of crates/mobile-link, which must reproduce
them: text envelopes as JSON values, binary frames byte for byte.
"""
import hashlib, json, struct, sys

API_GENERATION = 1
HOST_CAPABILITIES = ["pairing.ticket-exchange.v1", "stream.message-parts.v1", "sessions.list-window.v1"]
CLIENT_CAPABILITIES = ["stream.message-parts.v1"]
VERSION = 1
CHUNK_BYTES = 768 * 1024
META = {"runtimeId": "rt-1"}


def canonical(value):
    """JSON with sorted keys at every depth and no spaces."""
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def frame(header, chunk):
    head = canonical(header).encode("utf-8")
    return bytes([VERSION]) + struct.pack(">I", len(head)) + head + chunk


def frames(id_, first, body):
    chunks = [body[i:i + CHUNK_BYTES] for i in range(0, len(body), CHUNK_BYTES)] or [b""]
    out = []
    for seq, chunk in enumerate(chunks):
        header = dict(first) if seq == 0 else {}
        header.update({"id": id_, "seq": seq, "final": seq == len(chunks) - 1})
        out.append((header, chunk))
    return out


def pattern(length):
    return bytes(i % 251 for i in range(length))


requests = [
    {"name": "capabilities", "request": {"id": "rpc-1-1", "deviceToken": "tok", "method": "runtime.clientCapabilities.update",
                                         "params": {"apiGeneration": API_GENERATION, "clientCapabilities": CLIENT_CAPABILITIES}}},
    {"name": "status", "request": {"id": "rpc-1-2", "deviceToken": "tok", "method": "status.get", "params": {"probe": True}}},
    {"name": "router call", "request": {"id": "rpc-1-3", "deviceToken": "tok", "method": "request", "params": {
        "body": {"content": "two", "expected_revision": "sha256:ab", "relative_path": "a b.md"},
        "method": "PUT", "path": "/rpc/projects/p%201/file", "query": {"kind": ["x", "y"], "limit": 5}, "requestId": "rid-1"}}},
    {"name": "subscribe", "request": {"id": "rpc-1-4", "deviceToken": "tok", "method": "subscribe",
                                      "params": {"params": {"id": "r1", "stats_only": True}, "stream": "/rpc/task-runs/:id/diff"}}},
    {"name": "unsubscribe", "request": {"id": "rpc-1-5", "deviceToken": "tok", "method": "subscribe.unsubscribe",
                                        "params": {"subscriptionId": "sub-1"}}},
    {"name": "ticket exchange", "request": {"id": "rpc-1-6", "deviceToken": "ticket", "method": "pairing.exchangeTicket",
                                            "params": {"deviceToken": "ab" * 24}}},
]

replies = [
    {"name": "success", "reply": {"id": "rpc-1-3", "ok": True, "result": {"body": {"file": {"revision": "sha256:cd"}}, "status": 200}, "_meta": META}},
    {"name": "success without result", "reply": {"id": "rpc-1-2", "ok": True, "_meta": META}},
    {"name": "failure", "reply": {"id": "rpc-1-1", "ok": False, "error": {"code": "incompatible_api", "message": "update the older side",
                                                                            "data": {"apiGeneration": API_GENERATION}}, "_meta": META}},
    {"name": "failure without data", "reply": {"id": "unknown", "ok": False, "error": {"code": "bad_request", "message": "not a request", "data": None}, "_meta": {"runtimeId": None}}},
    {"name": "streamed", "reply": {"id": "rpc-1-4", "ok": True, "result": {"subscriptionId": "sub-1", "type": "ready"}, "_meta": META, "streaming": True}},
]

subscription_events = [
    {"name": "ready", "event": {"type": "ready", "subscriptionId": "sub-1"}},
    {"name": "message", "event": {"type": "message", "subscriptionId": "sub-1", "data": {"payload": [{"op": "replace", "path": "/diffs", "value": {}}], "type": "json_patch"}}},
    {"name": "part", "event": {"type": "part", "subscriptionId": "sub-1", "text": "{\"type\":\"json_", "final": False}},
    {"name": "last part", "event": {"type": "part", "subscriptionId": "sub-1", "text": "patch\"}", "final": True}},
    {"name": "end", "event": {"type": "end", "subscriptionId": "sub-1"}},
    {"name": "end with error", "event": {"type": "end", "subscriptionId": "sub-1", "error": {"code": "reply_too_large", "message": "a stream message exceeded 4194304 bytes", "data": None}}},
]

single_frames = []
for name, header, chunk in [
    ("reply chunk", {"id": "r", "seq": 0, "final": True, "ok": True, "result": {"contentLength": 2, "contentType": "image/png", "status": 200}}, bytes([0xAA, 0xBB])),
    ("upload chunk", {"id": "u", "seq": 0, "final": True, "deviceToken": "tok", "method": "request", "params": {
        "method": "POST", "path": "/rpc/images/upload", "upload": {"contentType": "image/png", "field": "image", "fileName": "IMG_0412.png"}}}, b"PNG"),
    ("later chunk", {"id": "u", "seq": 1, "final": False}, b""),
]:
    single_frames.append({"name": name, "header": header, "chunkHex": chunk.hex(), "frameHex": frame(header, chunk).hex()})

payloads = []
for name, id_, first, length in [
    ("three-chunk reply", "rpc-7-2", {"ok": True, "result": {"contentLength": CHUNK_BYTES * 2 + 10, "contentType": "application/pdf", "status": 200}}, CHUNK_BYTES * 2 + 10),
    ("empty reply", "rpc-7-3", {"ok": True, "result": {"contentLength": 0, "contentType": "text/plain", "status": 204}}, 0),
    ("two-chunk upload", "rpc-7-1", {"deviceToken": "tok", "method": "request", "params": {
        "method": "POST", "path": "/rpc/tasks/t1/images/upload", "upload": {"contentType": "image/jpeg", "field": "image", "fileName": "shelf.jpg"}}}, CHUNK_BYTES + 1),
]:
    body = pattern(length)
    payloads.append({
        "name": name, "id": id_, "first": first, "bodyLength": length,
        "frames": [{"headerJson": canonical(h), "chunkLength": len(c), "sha256": hashlib.sha256(frame(h, c)).hexdigest()}
                   for h, c in frames(id_, first, body)],
    })

vectors = {
    "description": "Plaintext layer of the chro mobile link: RPC envelopes of text frames (compare as JSON values) and binary frames (compare bytes). Payload bodies are bytes i % 251 for i in 0..bodyLength.",
    "apiGeneration": API_GENERATION,
    "hostCapabilities": HOST_CAPABILITIES,
    "clientCapabilities": CLIENT_CAPABILITIES,
    "requests": requests,
    "replies": replies,
    "subscriptionEvents": subscription_events,
    "binary": {"version": VERSION, "chunkBytes": CHUNK_BYTES, "frames": single_frames, "payloads": payloads},
}

with open(sys.argv[1], "w", encoding="utf-8") as out:
    json.dump(vectors, out, indent=2, ensure_ascii=False)
    out.write("\n")
