# iPhone app

Chro for iPhone is a Rust/GPUI app: Cargo package `ios`, executable
`chro-ios`, bundle identifier `com.chro-ai.ios`. GPUI owns the process; UIKit
is used only for the camera, web views, photos, speech, notifications and
the tab bar (`src/bridge`). The phone talks to the desktop's embedded server over the
end-to-end encrypted mobile link (`mobile-link`, feature `client`, handshake
v4). The desktop accepts v2 and v3 from earlier phones. This phone
requires a desktop with v4 support and never retries an older version.

## Layout

- `src`: the app. `cargo` on a Mac host builds a development window of the
  same app; the phone builds for `aarch64-apple-ios` (devices) and
  `aarch64-apple-ios-sim` (simulator).
- `assets`: what the executable embeds. `lucide/` and `session-icons/` are
  glyphs, `brand/` the agent marks, chro symbol and folder glyph, `fonts/`
  Inter and JetBrains Mono, `diagram/` the Mermaid page, library and its
  licence texts. `build.rs` turns the glyph directories into the GPUI asset
  tables.
- `bundle`: what Chro.app carries beside the executable. `Info.plist`, the app
  icon (`AppIcon.xcassets`, compiled by `actool`), the privacy manifest, and
  the entitlements of the simulator build (linked into the executable) and of
  the device build (in its signature).
- `scripts`: packaging, the simulator runner, TestFlight and the asset
  generators.

## Review a session on iPhone

Open the artifacts list in the conversation header to find edited files,
images and markup in loaded messages. Load older messages to extend the list.
Completed `html`, `htm` and `svg` fences have a static preview. Scripts and
external resources are blocked. Use Source for the original code.

Expand a preview and tap the pencil, or tap a chat photo to mark it up.
Attach adds a PNG to the current draft without sending it. The editor's
image viewer offers sharing and saving without attaching to a conversation.
In a run diff, use Before and After or Split to compare image revisions.

### View the Mac screen

On macOS 14 or later, open Chro → Settings → Mobile. Find the paired
iPhone and select **Share screen for 15 min**. Confirm the phone name and
grant macOS Screen Recording permission if prompted. If macOS asks you to
reopen Chro, do so and share again. The selected phone can see the whole
primary display, including other apps and notifications. Close sensitive
windows before confirming.

On iPhone, open the dock, tap the monitor next to the globe and select
**View Mac screen**. Use the zoom buttons and drag to read details. Tap
the percentage to fit the display. The viewer has no input or audio channel.
The desktop sends individual JPEGs on demand over the paired connection,
so the refresh rate depends on screen capture and network latency.

Going back or leaving the iPhone app clears the viewer. The phone can
request frames again until the 15 minutes expire. Use **Stop sharing**
in the Mac banner or Mobile settings to end access immediately. Closing
the Mac window that granted access also ends the session. Sharing is off
when Chro restarts.

### Preview a desktop development server

Start a trusted HTTP development server on 127.0.0.1 and launch the desktop
process with `CHRO_MOBILE_PREVIEW_PORT=5173` (substitute its port, 1024–65535).
This gives **all paired phones** GET access to that port, including paths
outside the current project. Only select a server whose contents you intend
to share. Restart Chro without the variable to disable sharing.

Open the globe tab in the iPhone dock and tap Open preview. Serve HTML at
`/` with local assets up to 8 MiB each. The preview blocks redirects and
external assets and restricts top-level navigation to the root page. Use
Reload after edits. WebSocket hot reload is unavailable.

## Build inputs

- `apps/desktop/Cargo.toml`: `build.rs` reads its explicit `[package]`
  version into `CHRO_RELEASE_VERSION`. The version chip, release notes and
  feedback name that release: the phone ships with the desktop.
- Root `CHANGELOG.md`: embedded at compile time for the release notes screen.
- `scripts/assets/session-icons.json`: the session icon paths, drawn into
  `assets/session-icons` by `scripts/generate-icons.mjs` (which also writes
  `assets/lucide` from `lucide-static`). A test checks the names against the
  titling call's list in `crates/executors/src/session_title.rs` and each
  embedded glyph against its path.
- `assets/diagram/mermaid.min.js` and `mermaid-licenses.txt`: copied by
  `scripts/import-diagram-library.mjs` from the version of the root's direct
  `mermaid` dependency that `bun.lock` resolves. The browser build embeds
  `js-yaml` 4.1.0, whose MIT notice is kept in
  `scripts/assets/bundled-licenses/yaml-parser-license.txt` (byte-equal to
  <https://raw.githubusercontent.com/nodeca/js-yaml/4.1.0/LICENSE>). The
  supply-chain workflow runs the importer with `--check`.

## Checks

On the build host (see the repository `AGENTS.md`):

```sh
opdev ~/.claude/skills/macos-cross/build.sh test -p ios --locked
opdev ~/.claude/skills/macos-cross/build.sh clippy -p ios --all-targets --locked -- -D warnings
opdev ~/.claude/skills/macos-cross/build.sh ios -p ios --bin chro-ios --locked --target aarch64-apple-ios --profile preview
```

CI runs the same: `check.yml` lints the workspace and lints package `ios` for
`aarch64-apple-ios`; `ios-check.yml` tests the app on macOS, builds it for
devices and packages it with `scripts/bundle-app.sh --device`, which fails on a
malformed bundle, a bad signature, a binary for the wrong platform, minimum OS
or SDK, a missing app icon or entitlements that do not match the bundle.

## Run on the simulator

```sh
opdev apps/ios/scripts/run-simulator.sh --screenshot /tmp/chro-ios.png
```

It builds for the simulator (`--profile preview` unless Cargo arguments follow
`--`), packages Chro.app with `bundle-app.sh`, installs it on the simulator
"Chro GPUI" (an iPhone 16 Pro made on first use) and launches it. `src/launch.rs`
lists the launch arguments that open a given screen.

## TestFlight

```sh
ASC_KEY_ID=… ASC_ISSUER_ID=… ASC_KEY_PATH=/path/outside/repo/AuthKey_….p8 \
  opdev apps/ios/scripts/testflight.sh [build number]
```

`testflight.sh` runs `scripts/release.py check`, builds `chro-ios` for
`aarch64-apple-ios` with the release profile on the build host, packages and
checks Chro.app with `bundle-app.sh --device --build-number <n>`, lays it out
as `apps/ios/build/testflight-<n>/Chro.xcarchive`, then exports the archive
with automatic signing: Xcode signs it with the team's cloud-managed
distribution certificate and uploads the build and symbols. External testing
requires separate review and distribution steps. With
`--no-upload` it stops before the export and needs no key.

### Desktop installation link

Settings → Mobile shows an iPhone installation QR code. The button copies
the same public link so it can be opened on the iPhone. Opening the link
on an Apple silicon Mac can install the iPhone app alongside the desktop app.
In App Store Connect, check the TestFlight settings for each public tester
group and keep testing on Apple silicon Macs disabled.

Once the external group has a public link, use its exact
`https://testflight.apple.com/join/<code>` URL as the desktop build variable
`CHRO_TESTFLIGHT_URL`. The desktop release workflow reads the repository
variable of the same name. For a Spark build, include `CHRO_TESTFLIGHT_URL`
in `MACOS_CROSS_ENV`. A changed invitation requires a new desktop build.

Without a valid invitation URL, the copied link and QR code point to the App Store
listing for TestFlight. A separate invitation is then required to install
chro. Use the iPhone camera for installation and the scanner in chro for
pairing. The installation code is hidden while a pairing code is active.

### Archive checks

Run `opdev apps/ios/scripts/testflight.sh --no-upload` to build an archive
without signing credentials. Choose a fresh build number if the output
directory already exists. The device release keeps line tables and an
unstripped debug map on the build host. The packaging step fetches just
the objects in that map from the same worktree and toolchain cache,
links `dSYMs/Chro.app.dSYM`, strips the app copy and signs it. It requires
source lines and matching arm64 UUIDs. A change to the driver's mount
paths or checkout naming also needs a review of `scripts/archive-symbols.sh`.

### Privacy and notices

- Pairing connects directly to the supplied host and port. The camera
  scans its QR code. Photo attachments use the system picker. Dictation
  uses the microphone and speech recognition, which may run remotely.
  The image viewer offers Save Image in the share sheet. Its add-only
  photo library description covers saving the image with any markup.
- The app uses standard defaults and accesses file metadata inside its
  container. Recheck the release imports and selectors after dependency
  changes, including disk capacity, uptime and active keyboards.
- Sending feedback posts the category, text, platform and app version
  to `https://api.chro-ai.com/feedback`. The service stores them with
  the request user agent when present and can notify a configured webhook.
  The app supplies no account or device ID. The manifest covers support
  requests, other feedback and technical context for app functionality.
- The bundle carries the diagram notices and `bundle/*-notices.txt`.
  Refresh the asset notices when changing fonts or glyphs. For device
  dependencies, compare the package names and versions in the index with
  the external sources in the device release compiler dependency files
  (`.d`) from a fresh build. Include licence and copyright texts from the
  corresponding packages or their upstream repositories. Refresh the
  runtime notices from the pinned toolchain's `COPYRIGHT-library.html`.
