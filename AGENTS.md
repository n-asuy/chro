./README.md

# Repository guide

Chro is a Rust workspace. The desktop process lives in `apps/desktop`; it
re-executes its own binary in headless mode for the embedded server. A separate
`chro-server` installation and a sibling dependency symlink are not required.

## Fast development loop

Here `build.sh` means the installed Spark driver at
`~/.claude/skills/macos-cross/build.sh`, invoked with `opdev`. Pass `--locked`
to each job. Workspace-wide jobs include speech inference and use the
CMake-enabled speech wrapper below.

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
- Check the integration boundary on Spark with `build.sh check -p chro-server -p backend-client -p app`.
- Run focused tests with `build.sh test -p <crate>`; the full gate is
  `build.sh test --workspace --all-targets --locked`.
- Match CI with `build.sh clippy --workspace --all-targets --locked -- -D warnings`.
- Check formatting on Spark with the pinned toolchain:
  `opdev ~/.claude/skills/macos-cross/build.sh fmt --all -- --check`.
- Private parity evidence: `parity-harness check`; Windows payloads:
  `parity-harness check-windows-binary <exe> --desktop-resources`.
- API is excluded from the root workspace and keeps its independent build/lockfile.
- Root JavaScript tooling, API, npm distribution, and iOS have separate gates.

Tests named `*_against_real_server.rs` are intentionally ignored in the
default suite. Run them explicitly with `build.sh test -p backend-client --test
<name> -- --ignored` after setting the prerequisites named in the test.

## Architecture map

- `apps/desktop`: GPUI host and UI orchestration
- `crates/server`: embedded HTTP/WebSocket server
- `crates/backend-client`: authenticated server client and supervisor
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
Spark. Use `opdev bash scripts/speech-cross-build.sh check|clippy|test|build ...
--target-dir target/<session-name>`; it extends the macos-cross image with CMake
and isolates sources and artifacts in a unique session-specific Spark source
directory. It generates a temporary build driver, pins
its CMake-extended Dockerfile, and passes `-j 4` to every Cargo build/check/test/lint
job. Commit before each run and build the release binary only once for the final
on-screen check. Metal sources are
embedded and compiled at runtime; no `xcrun metal` build step is intended. Model
weights are opt-in downloads under the profile's `speech-models/` directory and
must never be committed. The speech build wrapper is maintained with release tooling. If testing a temporary
copy, isolate its scratch directory, generated driver, image prefix, and remote
source directory from other sessions.
