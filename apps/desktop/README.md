# Chro desktop

Chro's desktop is the native Rust/GPUI `app` package in the root workspace.
Its sources and assets live here; release inputs live in `packaging/`.
The app re-executes `chro-gpui --chro-embedded-server` to run its authenticated
backend in a separate process. No sibling server installation is needed.

Build from the repository root on Spark:

```sh
~/.claude/skills/macos-cross/build.sh build -p app --profile preview --locked
```

Launch the returned `target/aarch64-apple-darwin/preview/chro-gpui`
binary. Use `--data-dir /tmp/chro-desktop-profile` for an isolated profile.
The default root Cargo member is this desktop. See [AGENTS.md](../../AGENTS.md)
for workspace tests, Clippy and the CMake-enabled speech build.

The framework/editor dependencies retain the root manifest's pinned Git
revision. Compile-time contract data is in `crates/server-contract/data`;
shared UI test fixtures are in `crates/shell/testdata/`. Private evidence stays in root docs.

## Idle measurement

Use a separate `--data-dir` profile with the conversation already open, then
set `CHRO_PERF=1`, `CHRO_PERF_SCENARIO=idle`, `CHRO_PERF_TASK_ID` to its task UUID,
and `CHRO_PERF_REPORT` to the output JSON path. Start through `opdev` as usual.
`CHRO_PERF_IDLE_MS` defaults to 30000 (range 1000–60000);
`CHRO_PERF_EXIT_AFTER_REPORT=1` quits that isolated instance after reporting.

The scenario waits for the real conversation and file panel, allows three
seconds for entrance motion, then observes without injecting input or requesting
frames. The report includes painted main-window roots, idle FPS, kernel-accounted
main-thread CPU, and mean shell construction plus root layout/prepaint/paint work
per frame. The latter excludes GPU execution and is null when no frames paint.
`fixture_ready` and `idle_cpu_target_met` are separate checks. Ordinary feed,
animation, accessibility and native-pane work remains enabled. The scenario does
not activate a window unless `CHRO_PERF_ACTIVATE=1` is set. That option activates
once before settling, and the report records activation changes during the
interval. Launching the desktop can still take focus.
`CHRO_PERF_FOCUS_COMPOSER=1` focuses the open conversation's composer before
settling, including its normal caret blinking in the workload. The report
records composer focus at both boundaries for matched comparisons.
For a separate macOS background-window case, `CHRO_PERF_DEACTIVATE=1`
deactivates only the isolated application before settling. It keeps the
conversation and its input focus mounted, so inactive caret wakeups can be
compared without disabling the caret feature or changing its blink interval.
