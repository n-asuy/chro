./README.md

# Repository guide

Chro is a Rust workspace. The desktop process lives in `apps/desktop`; it
re-executes its own binary in headless mode for the embedded server. A separate
`chro-server` installation and a sibling dependency symlink are not required.

## Fast development loop

Here `build.sh` means the installed Spark driver at
`~/.claude/skills/macos-cross/build.sh`, invoked with `opdev`. Pass `--locked`
to each job. The installed driver image includes CMake and libclang for speech inference,
so workspace-wide jobs use this same driver.

- Run the desktop app: build the `preview` profile, then launch its binary:
  `opdev ~/.claude/skills/macos-cross/build.sh build -p app --profile preview --locked`
  (lands in `target/aarch64-apple-darwin/preview/chro-gpui`). It behaves like
  the release app (no debug assertions, the real data directory) but skips the
  whole-program LTO that makes a release link take tens of minutes. The
  `release` profile is for shipping and CI only. GPUI compiles its shaders at
  run time (`runtime_shaders`), so the build needs no Metal compiler.
- Never run Cargo on this Mac. Do not pass `--target-dir` or `-j`: each
  worktree has its own source tree and target directory on Spark, so sessions
  never wait for each other, and compiled dependencies are shared through the
  build image's sccache. A worktree's first build takes about 3 minutes; after
  that a one-file edit to `app` rebuilds in about 20 seconds.
- A job that can outlast the 30-minute command limit (the full test or clippy
  gate, a first build on a busy host) goes through `start` and
  `wait`, never `&` plus `sleep`:
  `id=$(opdev ~/.claude/skills/macos-cross/build.sh start test -p app --locked)`
  then `~/.claude/skills/macos-cross/build.sh wait "$id"`. `wait` returns the
  moment the job ends with its output and exit status, or exits 75 after 25
  minutes with the job still running; call it again.
- Check the integration boundary on Spark with `build.sh check -p chro-server -p backend-client -p app --locked`.
- Run focused tests with `build.sh test -p <crate> --locked`; the full gate is
  `build.sh test --workspace --all-targets --locked`.
- Match CI with `build.sh clippy --workspace --all-targets --locked -- -D warnings`.
- Check formatting on Spark with the pinned toolchain:
  `opdev ~/.claude/skills/macos-cross/build.sh fmt --all -- --check`.
- Normal packaging/current-contract gate: `parity-harness check`. Historical
  migration evidence is opt-in with `parity-harness check-historical`; Windows payloads:
  `parity-harness check-windows-binary <exe> --desktop-resources`.
- API is excluded from the root workspace and keeps its independent build/lockfile.
- Root JavaScript tooling, API and npm distribution have separate gates.
- The iPhone app (`apps/ios`, package `ios`) is a workspace member: test and
  lint it per crate like the others, build it for a device or the simulator
  with the `ios` job (`build.sh ios -p ios --bin chro-ios --locked [--target
  aarch64-apple-ios]`), and see `apps/ios/README.md` for the simulator runner
  and TestFlight.

Real-server tests are modules under `crates/backend-client/tests/it/`, all
compiled into the single `it` integration-test target (`autotests = false`).
They are intentionally ignored in the default suite. Run a module explicitly
with `opdev ~/.claude/skills/macos-cross/build.sh test -p backend-client --test it
--locked -- <module_name> --ignored` after setting the prerequisites named in
the test, such as `CHRO_GPUI_SERVER_BIN` and an isolated database. A module's
filename is not a separate Cargo test target.

## Architecture map

- `apps/desktop`: GPUI host and UI orchestration
- `apps/ios`: the iPhone app (GPUI), linked to the desktop by `crates/mobile-link`
- `crates/server`: embedded HTTP/WebSocket server
- `crates/backend-api`: the shared typed client, request methods and feed protocols
  used by native and browser hosts
- `crates/backend-client`: native authenticated HTTP/WebSocket transport adapters
  and embedded-server supervision; constructs the typed client from `backend-api`
- `crates/backend-protocol`: transport-independent models and reducers
- `crates/server-contract`: shared wire types
- `crates/workspace`: persisted workspace/domain state
- `crates/editor-view`, `terminal-*`, `browser-*`: feature surfaces
- `docs/parity`: private behavior inventory and evidence

Keep wire changes backward-compatible with serde defaults where practical.
Preserve unknown wire values. File writes must retain atomicity, permission,
and optimistic-concurrency guarantees. Do not edit generated or dependency
output under `target/`.

The repository may be used through multiple worktrees. Preserve unrelated
changes, avoid local path dependency substitutions, and never assume another
worktree's `target/` contents are safe to delete.

## Native speech build

Speech inference lives in the `speech-engine` cdylib, a signed native pack the
speech worker admits at run time; the app does not link it. That crate builds
native inference with CMake and libclang on
Spark. The installed `~/.claude/skills/macos-cross/build.sh` image already
includes CMake and libclang; there is no repository speech-cross-build wrapper.
Use the same `opdev .../build.sh check|clippy|test|build ... --locked` commands
as other crates, including `start` and `wait` for long workspace jobs. Do not
override `--target-dir` or `-j`: the driver isolates each worktree on Spark.
Commit before each run. Metal sources are embedded and compiled at runtime;
no `xcrun metal` build step is intended. Model weights are opt-in downloads
under the profile's `speech-models/` directory and must never be committed.
