Measured on 2026-12-02/03 JST, Apple M4 Max, 128 GiB RAM, macOS 26.5.2
(25F84). The branch was rebased cleanly onto `7eccb4e2` before this work.
Both the UI thread and the whole isolated UI process now remain below 5% in
ordinary, foreground preview launches with the loaded composer focused.
The user's running application/server were left untouched. Confirmation on
the user's actual dataset remains outstanding; these are isolated-copy results.

The two production changes are `01f2dcd8` (native pointer policy) and
`6883c597` (navigation projection inputs). `ca7bce18` adds common, opt-in CPU
accounting to the baseline and final builds. All changes are in `apps/desktop`;
the dependency lock remains on Vorpal `1abd02a9`. There is no new Vorpal bundle.

**Ordinary preview, independent OS counters.** `--normal` removes every
`CHRO_*` variable and `GPUI_PROFILE_RENDER_PHASES` from the launched application.
The observer verifies this against the owned process environment, retaining
variable names only. It identifies the actual UI thread using `sample` before
measurement, then reads user + system CPU with `libproc`. Process totals include
UI process workers and exclude its separate embedded server. One CPU core is
100%. The observer calibrates thread and process clocks against its own POSIX
clocks; process counters require the machine's Mach timebase (125/3 here).

Both sides use identical fixture copies, preview profile, native activation,
an actual AX Focus action on the loaded composer, three seconds of settlement,
and three consecutive five-second intervals. Foreground ownership is checked
about ten times per second throughout; all checks passed and the focused role
was `AXTextArea`. There is no debugger/profiler attached during these intervals.

| Build / capture | Interval | Main CPU | UI process CPU |
|---|---:|---:|---:|
| `7eccb4e2` + common instrumentation, `before-normal-05` | 0 | 5.09% | 9.35% |
| same | 1 | 4.91% | 9.02% |
| same | 2 | 4.91% | 9.16% |
| final `6883c597`, `nav-normal-03` | 0 | 1.44% | 2.72% |
| same | 1 | 1.65% | 3.06% |
| same | 2 | 1.59% | 2.97% |

Means: main **4.97% → 1.56%**, whole UI process **9.18% → 2.92%**.
A separate final capture (`nav-normal-02`, identical production code, earlier
test-only revision) measured main 1.46–1.52%, process 2.85–2.94%.
Earlier valid normal-mode captures are retained as corroboration in
[results.json](results.json); they used the earlier startup-focus protocol and
are not substituted into this matched table.

**Why drawing did not account for the idle CPU.** Added opt-in, thread-local
CPU scopes around the entire App update/flush boundaries of edge polling,
housekeeping and activation polling, plus detailed native/IPC subscopes.
Nested scopes report exclusive time, so children are not added twice.
`CHRO_PERF_IDLE_CALLBACKS=1` enables coarse scopes; `2` enables detailed scopes.
Both are off by default, including in the ordinary-preview table above.
Clock failures were zero in the valid instrumented intervals.

1. The hidden edge's existing 8 ms input loop still ran about 118 times/sec
   while the main window was active. Every call wrote the same
   `NSWindow.setIgnoresMouseEvents` value. Detailed scopes directly measured
   **0.383–0.450 percentage points** inside that setter boundary in settled
   baseline intervals. In the pointer-only build this fell to **0.011–0.012**,
   with the sampling rate unchanged (118–119/sec). The fix queries the actual
   native property and writes only when it differs from the required value.
   Input capture/release and changes made by another native owner remain live.
   This removes redundant native mutations without slowing input polling.

2. Much of the baseline CPU was outside synchronous app/scene scopes. In
   coarse settled captures, subtracting scene-production + renderer CPU and
   exclusive callback CPU leaves **2.38–3.62 points**. The pointer-only change
   reduces this residual to **0.77–0.80 points** in `after-coarse-04`. Independent
   ordinary launches also show process Mach calls falling from about
   **4,536/sec to 709/sec**, and messages sent from **2,176/sec to 264/sec**
   (`before-normal-05` versus pointer-only `after-normal-06`). This supports
   deferred native/runtime work induced by the repeated native mutation.
   It does not identify every residual native call or prove a particular
   WindowServer implementation; the residual is explicitly subtraction,
   not a directly attributed stack total.

3. After the pointer fix, main CPU was already about 1.6–1.9%, but the whole
   process still used about **5.2–5.7%**. Per-thread OS counters put the extra
   work on Tokio workers. A settled three-second sample, taken *after* the
   CPU intervals (`after-normal-06/settled.sample.txt`), showed
   `drive_session_list` / `drive_session_list_tracked` calling
   `backend_client::nav::build_nav`, formatting `relative_time`, allocating,
   sorting and dropping `NavTask` vectors. Separate worker subtrees contained
   26, 20 and 5 samples under this task; these are sample hits, not percentages.
   Code inspection showed the caller rebuilt all 2,049 tasks after **every**
   select wakeup, including unrelated 200 ms command drains, 500 ms UI-state
   flushes and 2 s refreshes. The app now caches the projection until task or
   project inputs change, or the earliest actual relative-time label boundary
   arrives. Deadlines match the existing backend function at minute, hour,
   day, week, month and year boundaries, including future timestamps.
   Existing command and persistence cadences are unchanged. Data changes
   publish immediately; the existing 200 ms drain still bounds clock-label
   latency. The redundant 60 s reproject timer is unnecessary and was removed.
   Pointer-only process mean **5.42% → final 2.92%** (different launches, not an
   exact additive attribution of all workers).

**Remaining settled callbacks and frames.** The final idle harness reports:

| Source | Calls/sec | CPU points, final intervals 1 / 2 | Reason retained |
|---|---:|---:|---|
| Edge input/update boundary | 118.5 / 118.8 | 0.456 / 0.351 | Existing edge input sampling; redundant native mutation removed |
| Main + edge housekeeping | 19.6 / 19.2 | 0.106 / 0.077 | Existing command/IPC/tray/change maintenance |
| Native activation observer | 9.8 / 9.6 | 0.0069 / 0.0060 | Tracks native app/window activation |
| Feed application | 0 / 0 | 0 / 0 | No changed feed |
| Accessibility publication | 0 / 0 | 0 / 0 | No changed data, focus or bounds |
| Draw + native renderer | about 2 frames/sec | 0.565 / 0.483 | Retained focused-composer caret blink |
| Outside these timed scopes | — | 0.728 / 0.658 | Remaining runtime/native dispatch, obtained by subtraction |

The timer scopes include App flush at the callback boundary. Detailed
subscopes additionally account for edge database reads, cursor/native-state
queries, IPC drains and tray/change-base maintenance. All raw exclusive and
inclusive totals and hit counts are retained in `results.json`.
No display-rate root render loop remains in these settled captures; all region
render counts, root preparations and AX publications are zero. The edge itself
produces zero frames. Retained caret frames do no Graphite recordings.
The approximately 2 FPS caret cadence is unchanged from the baseline.

**Existing idle harness, full large fixture.** This second measurement uses
the same callback/render counters on both builds, rather than substituting
instrumented CPU for the ordinary-preview result. The fixture has 2,049 backend
tasks, 2,056 sidebar rows, 8,259 file-tree rows with 64 expanded directories,
and an open transcript with 4,801 entries / 8,501 rows (1,200 tool calls/code
blocks, 100 images over 20 local image files). Geometry is 1,384×1,006 logical
pixels at 2× scale, 120 Hz maximum. All intervals qualified as active/key,
composer-focused, with zero activation changes and zero edge frames.

| Capture | Interval | Main CPU | Process CPU | FPS | Scene work ms/frame | Shell renders / root prep / AX publications |
|---|---:|---:|---:|---:|---:|---:|
| `before-coarse-01` | 0 | 6.67% | 11.05% | 5.99 | 4.08 | 21 / 21 / 21 |
| same | 1 | 4.02% | 8.28% | 2.20 | 3.29 | 0 / 0 / 0 |
| same | 2 | 3.89% | 8.16% | 2.00 | 3.40 | 0 / 0 / 0 |
| final `nav-coarse-01` | 0 | 4.81% | 6.74% | 5.99 | 4.41 | 19 / 19 / 19 |
| same | 1 | 1.86% | 3.22% | 2.00 | 2.57 | 0 / 0 / 0 |
| same | 2 | 1.58% | 2.70% | 2.00 | 2.23 | 0 / 0 / 0 |

Every consecutive interval is shown, including interval 0's delayed initial
feed and finite transitions. It is not classified as settled idle and is not
discarded. The final initial interval's process CPU exceeds 5%; the ordinary
launch protocol above waits for loaded-composer focus before settlement.
Another baseline repeat (`before-coarse-02`) ranged 5.29–5.68% main CPU in its
two settled intervals, demonstrating run-to-run native overhead variation.
Scene work is CPU/wall work in `Window::draw` scene production, excluding
native presentation/GPU execution; `results.json` separately retains renderer
CPU and CPU-clock failures. It is not total frame latency or CPU divided by FPS.

**Tests and gates.** Each behavioral fix was run red first on Spark, then
implemented and rerun green. The accounting test was also run red first.

| Check | Evidence / result |
|---|---|
| Nested CPU accounting red | job `20261202-225700-61372`: exclusive 20 vs expected 15 |
| Native pointer writes red | `20261202-230332-64129`: 120 writes vs expected 1 |
| Navigation cache red | `20261202-235403-33938`: 120 unrelated rebuilds vs expected 0; immediate boundary test also failed |
| Focused green jobs | accounting `20261202-225900-61876`; pointer `20261202-230635-66071`; nav `20261202-235837-37523` (3 passed) |
| `test -p app --all-targets --locked` | `20261203-000441-46772`: **1,252 passed, 2 intentionally ignored** |
| `clippy -p app --all-targets --locked -- -D warnings` | `20261203-000944-52158`: passed |
| `fmt --all -- --check` | Spark pinned toolchain, passed after final Rust commit |
| Final preview | `20261203-001445-65991`, passed; binary SHA recorded in capture provenance |
| Workspace test / clippy | `20261202-232627-92458` / `20261202-233123-95739`: both blocked by missing `cmake` for `llama-cpp-sys-2` in the default Spark build image |

Navigation tests compare boundaries against the actual public backend label
function, exercise time advancing across 120 quiet 200 ms wakeups, immediate
input invalidation, future timestamps, empty inputs and backwards wall-clock
movement. Pointer tests cover capture/release and actual native state changing
under another owner. No packages were installed on Spark and no manual rustup
repair was necessary. The workspace gate needs a CMake-enabled build image;
the AGENTS-mentioned speech wrapper is absent from this checkout. No new GPUI
gate is required because this work makes no GPUI changes.

**Reproduction and audit.** Run one GUI copy at a time; these short launches
take focus. `probe.py` copies the fixture into a unique directory, rewrites its
repository paths, rejects server/UI discovery files, launches its own database
and embedded server, checks process ownership and terminates only its own copy.
`normal_cpu.py` is the independent observer. `tool-agent.py` is inherited from
the existing local perf harness and is not exercised by idle.

```sh
# Existing fixture generator (read-only reference):
# docs/parity/captures/20261202-transcript-scroll/make-fixture.py
# Reuse the same generated template/repository for every side of a comparison.
export CHRO_PERF_ROOT=/tmp/chro-idle-1f13-evidence
export CHRO_PERF_FIXTURE_TEMPLATE=/tmp/chro-transcript-scroll-evidence/fixture/template
export CHRO_PERF_REPO_TEMPLATE=/tmp/chro-transcript-scroll-evidence/fixture/repo
export CHRO_PERF_SOURCE_LABEL='<exact source revision>'
opdev python3 apps/desktop/perf/idle/probe.py measure <preview-binary> <unique-label> \
  --normal --bundle --activate-native --setup-ax-raise --setup-native-click \
  --duration-ms 5000 --intervals 3

# Separately, after that process has exited, collect app/frame counters:
GPUI_PROFILE_RENDER_PHASES=1 opdev python3 apps/desktop/perf/idle/probe.py \
  measure <preview-binary> <another-unique-label> --callbacks 1 \
  --bundle --activate-native --setup-ax-raise --setup-native-click \
  --duration-ms 5000 --intervals 3
opdev python3 apps/desktop/perf/idle/export.py "$CHRO_PERF_ROOT" \
  apps/desktop/perf/idle/results.json
```

`results.json` preserves all measured intervals for valid runs, with binary
SHA-256 provenance, user/system/thread CPU, qualification, callback and frame
counters. It also records rejected run names/reasons: focus loss, incomplete
capture, failed clock calibration, and one accidental concurrent-launch pair
(both excluded regardless of CPU). It removes fixture IDs, project-name prefix
and opaque thread addresses. Databases, tokens and multi-megabyte raw samples
are not committed. Raw evidence remains at `/tmp/chro-idle-1f13-evidence`.

Remaining work is user-data verification after review/merge and the blocked
workspace gate in a CMake-enabled image. The isolated measurements establish
the target under the loaded large-fixture conditions, not a universal guarantee
for every real profile or system state. No animations/features were disabled,
and no frame/input/command cap was introduced.
