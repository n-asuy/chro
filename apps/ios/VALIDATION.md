# iOS compatibility validation — 2026-11-30

Source implementation commit: `2ce62c6e`.
Canonical source checkout: `/tmp/ios-compat-chro-rs` at `aff686d1`.
Xcode: 26.6 (`17F113`); simulator: iPhone 17 Pro, iOS 26.5.

Only `apps/ios` was changed. No Cargo command, desktop launch, real signing,
TestFlight upload, push, merge or tag was performed.

## Unit and source gates

```sh
opdev swift test --package-path apps/ios/ChroKit
```

Passed: **1,099 tests in 139 suites**. This includes the canonical compatibility
regressions and the existing link, vector, session/reconnect, file revision,
automation, cloud result, image and dictation tests.

```sh
opdev python3 apps/ios/scripts/check-server-compatibility.py --canonical /tmp/ios-compat-chro-rs
```

Passed: unchanged operator DTOs, RPC schema lock, E2EE vectors and both preview
scripts; **161 upstream phone routes retained**, generation **1**; no executable
read of the retired desktop inputs.

```sh
opdev apps/ios/scripts/verify-archive.test.sh
```

Passed: all fabricated archive cases, Cargo version extraction, bundle refresh,
unchanged-file preservation, permission preservation and the mocked export
gate. The test's Xcode commands are mocks; they never sign or upload.

```sh
git diff --exit-code tauri-final -- apps/ios/ChroMobile/Resources/Assets.xcassets apps/ios/ChroMobile/Resources/Fonts
```

Passed: committed brand assets and the Inter font remain byte-for-byte the
`tauri-final` copies. The retired importer is no longer needed.

The standalone icon generator was copied with its local catalog into
`/tmp/ios-compat-icons/scripts`; these commands passed and reproduced all
48 committed session icons exactly:

```sh
opdev node /tmp/ios-compat-icons/scripts/generate-icons.mjs
diff -rq apps/ios/ChroMobile/Resources/Assets.xcassets/SessionIcon /tmp/ios-compat-icons/ChroMobile/Resources/Assets.xcassets/SessionIcon
```

## Temporary integration tree

The desktop/root changes are owned by other sessions and were not present in
this worktree. Build verification therefore used `/tmp/ios-compat-validation`:

1. Copy `apps/ios`, excluding SwiftPM/Xcode output.
2. Copy the canonical `crates/app/Cargo.toml` to `apps/desktop/Cargo.toml`.
3. Copy the two canonical preview JS resources to their retained server paths.
4. Prepend the canonical app changelog's `0.1.65` section to a temporary copy
   of this repository's root changelog, retaining its `0.1.64` phone notes.
5. Add `devDependencies.mermaid = "11.12.2"` to a temporary root manifest and
   copy this repository's `bun.lock`.

These are proposed integration inputs, not changes made to another owner's
files. The unintegrated worktree intentionally has no fallback for the missing
desktop Cargo manifest. Its current root changelog also has no `0.1.65` section.

A separate Mermaid-only installation at `/tmp/ios-compat-modules` used
`{"private":true,"dependencies":{"mermaid":"11.12.2"}}`, with this repository's
lockfile supplied before `opdev bun install`. This verifies that desktop
dependencies are unnecessary:

```sh
opdev node /tmp/ios-compat-validation/apps/ios/scripts/import-diagram-library.mjs --check --modules /tmp/ios-compat-modules/node_modules
```

Passed: bundled script and all license texts match Mermaid **11.12.2**.
The vendored parser notice also compared byte-for-byte with its upstream
`4.1.0/LICENSE`.

## Xcode gates

```sh
opdev xcodegen generate --spec /tmp/ios-compat-validation/apps/ios/project.yml
opdev xcodebuild build-for-testing -quiet \
  -project /tmp/ios-compat-validation/apps/ios/ChroMobile.xcodeproj \
  -scheme ChroMobile -configuration Debug \
  -destination 'generic/platform=iOS Simulator' \
  -derivedDataPath /tmp/ios-compat-validation/dd CODE_SIGNING_ALLOWED=NO
```

Passed. The generated project builds the fixture UI test target and bundles
the font, asset catalog, release metadata and preview resources. The first
smoke run exposed XcodeGen silently skipping the formerly optional resource
directory; `project.yml` now makes that directory required, and the rebuilt
bundle includes `InterVariable.ttf`, `Assets.car` and both release files.

```sh
opdev xcodebuild test-without-building -quiet \
  -project /tmp/ios-compat-validation/apps/ios/ChroMobile.xcodeproj \
  -scheme ChroMobile -configuration Debug \
  -destination 'platform=iOS Simulator,id=04A93C39-24A2-4D0D-A712-EDA6DB5CB03D' \
  -derivedDataPath /tmp/ios-compat-validation/dd -parallel-testing-enabled NO \
  -resultBundlePath /tmp/ios-compat-validation/ui-smoke-final.xcresult \
  -only-testing:ChroMobileUITests/SystemUITests/testReleaseNotesMarkTheCurrentVersion \
  -only-testing:ChroMobileUITests/SettingsUITests/testAgentsListsInstalledAgents \
  -only-testing:ChroMobileUITests/SessionConversationUITests/testImagesOfAReply \
  -only-testing:ChroMobileUITests/SessionConversationUITests/testDiagramsAreDrawnInTheThemeOnScreen \
  -only-testing:ChroMobileUITests/AutomationsUITests/testRunNowAndPauseResumeFromTheScheduleChip \
  -only-testing:ChroMobileUITests/BetaFeaturesUITests/testSigningInFromTheSwitchFollowsTheDesktopsBrowser \
  -only-testing:ChroMobileUITests/LiveDesktopUITests CODE_SIGNING_ALLOWED=NO
```

Passed: **6 fixture tests**, **0 failures**, **22 live tests skipped**. The
fixture checks cover release notes, installed agents, reply images, Mermaid
themes, automation controls and cloud sign-in state. The cloud test uses
fixture services and does not sign in to a real account.

```sh
opdev xcodebuild archive -quiet \
  -project /tmp/ios-compat-validation/apps/ios/ChroMobile.xcodeproj \
  -scheme ChroMobile -configuration Release -destination 'generic/platform=iOS' \
  -derivedDataPath /tmp/ios-compat-validation/device-dd \
  -archivePath /tmp/ios-compat-validation/Chro-final.xcarchive CODE_SIGNING_ALLOWED=NO
opdev /tmp/ios-compat-validation/apps/ios/scripts/verify-archive.sh /tmp/ios-compat-validation/Chro-final.xcarchive
```

Passed: the unsigned device archive carries **0.1.65** and its release notes.
The archive contains the font and compiled asset catalog, with no embedded
provisioning profile. Existing compiler warnings about actor isolation,
redundant `try`/`await` and an asset-symbol name collision remain nonfatal.

## Remaining integration work

The exact owner handoffs are in [README.md](README.md). Root dependency,
desktop manifest, changelog and workflow changes must land before the same
commands can run against the final combined checkout without staging.

The real paired-phone suite requires a freshly built canonical Rust server;
it was not run here. The selected fixture tests deliberately skip the live
suite, and the source audit plus in-process peer tests do not establish live
Rust runtime behavior. The full 219-test UI suite was not run.
