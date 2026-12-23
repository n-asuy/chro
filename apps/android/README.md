# Chro Lab for Android

This offline ARM64 experiment loads a Rust cdylib in a single Android activity.
It has its own application ID, `ai.chro.lab`, and requests no permissions.
The conversation is synthetic. Drafts have no send action. Pairing, persistent
credentials, notifications, real histories and release signing are outside this build.

## What runs

* Android owns the SurfaceView, lifecycle, keyboard and EditText. Changes in
  composing spans reach Rust even when the text itself stays the same.
* Choreographer pumps the foreground queue and GPUI frame requests. Touch
  coordinates are converted from physical pixels to logical pixels. The
  activity preserves the language and scroll offset across surface replacement.
* The phone library supplies Markdown replies, the theme, bundled fonts and
  assets. Its default `launcher` feature still selects the existing iOS binary.
  Android disables that feature and supplies its own GPUI platform. Keep
  `gpui_wgpu` pinned to the same Vorpal commit as the workspace GPUI.
* This platform implements just the services used by the preview. Many desktop
  services are unavailable. The native EditText is separate from the GPUI
  editor. Selection, clipboard and accessibility for GPUI content need further work.

## Build on Spark

Use the repository's installed macos-cross driver, a cached checkout of the
locked Vorpal revision, JDK 17, SDK platform 35, build tools 35.0.0, NDK
28.2.13676358 and an existing standard Android debug keystore. Set
`ANDROID_HOME` and put the JDK on PATH. Commit first. Run from the repository root.

```sh
opdev apps/android/scripts/spark.sh setup
opdev apps/android/scripts/spark.sh build
opdev apps/android/scripts/spark.sh clippy
opdev apps/android/scripts/spark.sh link-check
opdev apps/android/scripts/spark.sh fmt
```

Setup syncs the ARM64 API 26 sysroot subset and runtime libraries into the
Spark cache. The driver uses the macos-cross image's Clang and the Rust
toolchain's LLD. Rust compilation stays on Spark. A PATH guard checks cached
SSH dependency revisions with Git and refuses other local Cargo invocations.
The build prints a temporary debug APK path after signing and verification.
The link check compiles the client library without contacting a desktop.

## Check on a disposable emulator

Use a fresh AVD named `ChroLab` with API 32 Google APIs ARM64, 800 by 1640
pixels, 320 dpi and host GPU acceleration. Use a dedicated AVD directory.
The checks install the debug app and a separate test APK, restart only the
lab app and enter synthetic text. They require ImageMagick and an unlocked
emulator with its software keyboard enabled.

```sh
opdev "$ANDROID_HOME/emulator/emulator" -avd ChroLab -port 5590 -no-snapshot -gpu host -no-audio
# In a second shell, after boot, set APK to the path printed by the build.
opdev apps/android/scripts/smoke.sh emulator-5590 "$APK"
```

Review the captured PNGs in the directory printed by the test. See the
[API 32 verification record](../../docs/e2e/20261223_android-gpui.md) for
GPU limitations, the exact checks and the evidence.
