# Chro Lab for Android

The phone companion's screens in Material 3, drawn with GPUI on an Android
surface. This ARM64 build has its own application ID, `ai.chro.lab`, and
opens a synthetic workspace: it does not pair with a desktop, and nothing
typed or answered leaves the device. Release signing is outside this build.

## What runs

* Four destinations in a navigation bar: Sessions, Inbox, Automations and
  Search. Sessions lists every session by day with delegations nested and
  finished ones folded. Inbox answers questions in place and lists unread
  results. Automations and Search show their app bar only.
* A conversation with its delegation steps, the delegation chips and the
  composer. A session waiting on a question opens on a bottom sheet of its
  questions. The overflow menu opens References as a bottom sheet.
* System notifications: one ongoing update per session with delegated work
  in progress (promoted to a Live Update on Android 16), one per question
  with its options as replies, one per unread result. A reply answers the
  question in the app.
* The rules come from the iPhone app's library (`ios`, without its launcher):
  the session list layout, the Inbox, the question flow, relation marks and
  colours, agent marks and Markdown. This crate adds the Material components,
  the synthetic workspace and the Android platform.
* Android owns the SurfaceView, lifecycle, system bars, Back, notifications
  and an invisible EditText. Rust asks for the keyboard when a field is
  tapped and draws the text, composing spans included, in that field. The
  workspace and navigation survive surface replacement within the process.

## Build on Spark

Use the repository's installed macos-cross driver, a cached checkout of the
locked Vorpal revision, JDK 17, SDK platform 36, build tools 35.0.0, NDK
28.2.13676358 and an existing standard Android debug keystore. Set
`ANDROID_HOME` and put the JDK on PATH. Commit first. Run from the repository root.

```sh
opdev apps/android/scripts/spark.sh setup
opdev apps/android/scripts/spark.sh build
opdev apps/android/scripts/spark.sh clippy
opdev apps/android/scripts/spark.sh link-check
opdev apps/android/scripts/spark.sh fmt
opdev ~/.claude/skills/macos-cross/build.sh linux test -p chro-android --locked
```

Setup syncs the ARM64 API 26 sysroot subset and runtime libraries into the
Spark cache. The driver uses the macos-cross image's Clang and the Rust
toolchain's LLD. Rust compilation stays on Spark. A PATH guard checks cached
SSH dependency revisions with Git and refuses other local Cargo invocations.
The build prints a temporary debug APK path after signing and verification.
The screens and their state build for every target, so their tests run on
Spark's Linux host.

## Check on an emulator

Use an API 32 Google APIs ARM64 image with host GPU acceleration and a
display of 800 by 1640 pixels at 320 dpi. A fresh AVD named `ChroLab` in a
dedicated AVD directory needs about 7.4 GB free for its data partition. With
less space, start an existing API 32 AVD with `-read-only`, which discards
every change on exit, and set the display with `wm size 800x1640` and
`wm density 320`. The checks require ImageMagick.

```sh
opdev "$ANDROID_HOME/emulator/emulator" -avd ChroLab -port 5590 -no-snapshot -gpu host -no-audio
# In a second shell, after boot, set APK to the path printed by the build.
opdev apps/android/scripts/smoke.sh emulator-5590 "$APK"
```

The check installs the app and a separate test APK, walks the destinations,
the question sheet, the conversation and References, counts the posted
notifications, confirms that the view survives Home and return, and types
composing text into the composer through a test input connection. Review the
captures in the directory it prints. See the
[verification record](../../docs/e2e/20261225_android-material-screens.md).
