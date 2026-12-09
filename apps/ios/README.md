# iPhone client

The phone connects to the canonical server through the E2EE v2 mobile listener.
It does not link Rust or require the former web desktop.

## Build inputs

- `apps/desktop/Cargo.toml`: the explicit `[package].version`, read by
  `scripts/release-version.py` without invoking Cargo. The release chip and
  bundled release metadata use this version.
- Root `CHANGELOG.md`: copied by `scripts/bundle-changelog.sh` before each app
  build. `scripts/verify-archive.sh` requires notes under the built version.
- `ChroMobile/Resources/Fonts` and `Assets.xcassets`: committed Inter font,
  agent marks, folder glyph, application icon and brand symbol preserved from
  `tauri-final` (`241def612249dcbe7d0b4960bd1287cb9bb6425c`). The old brand importer
  is retired. Builds do not regenerate or fetch these assets.
- `scripts/assets/session-icons.json`: paths preserved from the same snapshot;
  `scripts/generate-icons.mjs` uses this local catalog. Swift tests compare its
  generated assets and names with `crates/executors/src/session_title.rs`.
- `crates/mobile-link/testdata/e2ee-v2-vectors.json`: shared Rust/Swift crypto
  vectors, read directly by Swift tests.
- `crates/server/src/routes/rpc/{preview_link_bridge,preview_annotation_overlay}.js`:
  the actual server preview resources, bundled by `project.yml` for fixtures.
- `ChroKit/Sources/ChroDiagrams/Resources`: committed diagram script and notices;
  no JavaScript install is needed to build the app.

The diagram import/check requires a root **direct** devDependency:

```json
"mermaid": "11.12.2"
```

The release owner must add it to root `package.json` and regenerate `bun.lock`,
preserving that resolved version when removing the desktop workspace. The
importer checks the root pin, installed version, lock and bundled files. The
browser bundle embeds `js-yaml` 4.1.0 even though a Mermaid-only install does
not install it. Its original MIT notice is retained in
`scripts/assets/bundled-licenses/yaml-parser-license.txt`, byte-equal to
<https://raw.githubusercontent.com/nodeca/js-yaml/4.1.0/LICENSE>. The importer
requires the same source-map version before using this notice.

## Canonical protocol review

Source: chro-rs `aff686d1`; upstream phone baseline: `241def61`.

| Surface | Result |
| --- | --- |
| Operator API | `server-contract/src/operator/api.rs` is byte-equal to the old root module. Routes/envelopes only change Rust module references. Swift continues using `/v1` envelopes through the link. |
| Config accent | The shared config retains unknown JSON. The actual appearance route still emits nullable `accent` and accepts a partial write with a string or explicit null; it normalizes hex seeds. Swift tests cover missing/null/read/set/reset and ignore additional keys. |
| Executors | Gemini and Grok are recognized in installation reports, settings, runtime selection and conversations. Unknown executor strings survive decoding and session updates. Cloud remains restricted to Claude Code, Codex and pi, as on the server. Gemini has no effort picker; Grok offers low through xhigh. |
| Log types | Command descriptions are optional. Swift preserves them and prefers nonempty descriptions in activity summaries; expanded details retain the command, output and exit status. Older payloads without descriptions still render. Boxed Rust actions do not change JSON. |
| Mobile link | E2EE v2 vectors are unchanged; existing handshake, framing, replay, pairing, binary upload and capability tests exercise them. Unix directory sync in the Rust storage layer does not change the wire. |
| Server auth | HTTP bearer and preview cookies protect the ordinary listener. `mobile::dispatch::device_router` calls `routes::api_router` through the device allowlist, independently of `auth::enforce` on the HTTP listener. The mobile WebSocket authenticates with the encrypted device token; the phone must not acquire an owner bearer token. Preview assets are transported through the encrypted link. |
| Upstream mobile additions | All 161 allowed routes, generation 1 and the entire RPC schema lock are retained. Existing Swift tests cover automations, cloud access/result choices, reply images, dictation and stream capabilities. The preview scripts are unchanged. |

Run the static source audit against the immutable checkout:

```sh
opdev python3 apps/ios/scripts/check-server-compatibility.py --canonical /tmp/ios-compat-chro-rs
opdev swift test --package-path apps/ios/ChroKit
opdev apps/ios/scripts/verify-archive.test.sh
opdev node apps/ios/scripts/import-diagram-library.mjs --check
```

The archive tests create their own repository/manifests and mock Xcode's export
command. They do not sign or upload. To validate a built archive, use
`scripts/verify-archive.sh /path/to/Chro.xcarchive` in the integrated repository.

## Handoffs to other owners

- Desktop owner: land the canonical `apps/desktop/Cargo.toml`. The phone never
  falls back to a removed manifest. Its committed brand resources are already
  independent, so the former desktop sources can be deleted.
- Release/root changelog owners: prepend the canonical app's `0.1.65` notes to
  root `CHANGELOG.md`, keeping the existing phone notes/history, and keep the
  final reserved version aligned with the desktop package. The original root
  changelog has no `0.1.65` section, which the archive verifier correctly rejects.
- Release owner: add the exact Mermaid root pin above and refresh `bun.lock`.
  Add `apps/ios/scripts/assets/bundled-licenses/yaml-parser-license.txt` to
  the `paths` of `diagram-library-browser-build` in
  `tooling/provenance/third-party.json`, retaining the phone bundle notices.
- Release owner: replace the version extraction in
  `.github/workflows/ios-testflight.yml` with
  `version="$(python3 apps/ios/scripts/release-version.py)"` and update its error
  text to name `apps/desktop/Cargo.toml`.
- Release owner: extend `ios-check.yml` path filters to root `CHANGELOG.md`,
  `apps/desktop/Cargo.toml`, root `package.json`/`bun.lock`,
  `crates/{server,server-contract,config,executors,log-types,mobile-link}/**`.
  Retain both preview JS files and mobile vector files in export.
- Integration owner: run the live paired-phone suite against a freshly built
  canonical server in an isolated environment. Unit tests use an in-process
  protocol peer; the static source audit is not a live Rust server test.
