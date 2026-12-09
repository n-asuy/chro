Run matched preview binaries against a private, stripped fixture. Each run creates
its own profile, repository, app bundle and embedded server. It validates owned
process identities before cleanup. No running application profile is read.

```sh
CHRO_PERF_FIXTURE_TEMPLATE=/tmp/chro-metal-fixture/template \
CHRO_PERF_REPO_TEMPLATE=/tmp/chro-metal-fixture/repo \
CHRO_PERF_ROOT=/tmp/chro-metal-runs CHRO_PERF_SOURCE_LABEL=<chro-and-vorpal-commit> \
GPUI_PROFILE_RENDER_PHASES=1 opdev python3 scripts/renderer-perf/runner.py \
  measure /absolute/path/to/chro-gpui <unique-label> \
  --bundle --activate-native --setup-ax-raise --setup-native-click \
  --momentum --duration-ms 10000 --intervals 2
```

Omit `--momentum` for idle; use `--running` for the deterministic streaming agent,
or `--interaction` for the existing seven interaction phases. The latter needs
at least 30000 ms of process timeout. All bundle launches use `open -g`.
Activation and the initial composer click affect only the isolated window.

Momentum sends 120 Hz native wheel events, alternating a short touch gesture
with decaying momentum, then reversing direction. Before each HID event it
checks foreground PID and WindowServer ownership at the event location. It
stops immediately if either belongs to another process. `momentum.json` records
the delivery count and timing; raw interval reports include renderer/Graphite
counters. Use the second interval for warmed measurements. Reject a run with
activation changes, failed fixture readiness, missing transcript synchronization,
or lost composer focus. Native scroll travel should also be checked when
qualifying a new fixture; delivery counts alone do not prove visible movement.
`qualification.json` records rejection reasons for every interval, including
missing stream progress in running mode. A successful harness exit alone does
not qualify a CPU result. Trace/sample runs are marked as diagnostics.

Raw profiles, conversations, screenshots and logs stay outside Git. The harness
was extended from the existing layout-large measurement probe; it preserves the
application's reported measurements and golden thresholds.

`--setup-transcript-top` is a separate ambient control: before the existing
settle interval, it scrolls the owned transcript to the start and leaves the
live tail outside the viewport. Both builds must use the flag, and activation
metadata must confirm delivery. This is not interchangeable with the default
running scenario, whose visible finite tool-row animations may differ after
scroll restoration. The foreground/WindowServer checks also cover these setup
events. Keep the default running results in the audit when using this control.
`--setup-transcript-bottom` uses the same guarded setup to place the live tail
in view as a separate finite-animation control. The two setup flags are mutually
exclusive; both require the owned composer setup click. Compare each control
only against the same control on the other build, and verify screenshots and
stream progress as well as focus/activation qualification.

For frame-demand diagnosis, `trace` also accepts `invalidate_view` in
`CHRO_TRACE_KINDS`. A separately instrumented diagnostic binary may write element
identities to `CHRO_PERF_FRAME_TRACE`; the production renderer does not contain
that instrumentation. Never use diagnostic runs for the CPU comparison.

Background idle and background running need no foreground permission. Use
`--bundle --background` (optionally with `--running`) without activation, raise,
click, interaction or momentum flags; incompatible flags are rejected before
launch. Running starts the deterministic agent over the isolated server's RPC and
sends no input events. It uses `open -g`, disables app activation and
composer focus, and preserves the normal inactive-window/Edge behavior. These
reports remain ineligible for the foreground CPU comparison. The separate
`eligible_background_measurement` requires fixture readiness, synchronized
projection, inactive start/end, no activation changes and no diagnostic tracing;
with `--running` it also requires the task to run through the interval and the
stream to progress.
Report main-window and Edge renderer counters separately; total main-thread CPU
includes both. Cadence may differ from focused caret blinking, so do not label
background results as the focused idle result.

`foreground-suite.py` prepares the four-scenario comparison as one command. Its
default is plan-only: it hashes the binaries and prints the 16-run plan without
launching anything. Two rounds use baseline/candidate then candidate/baseline
order. Idle, running and momentum use three 20-second intervals, with the first
as warm-up; interaction keeps all seven existing phases. Allow approximately
15–20 minutes including isolated startup. It preserves every raw report and
stops on failed focus/input qualification rather than refocusing and retrying.

```sh
python3 scripts/renderer-perf/foreground-suite.py \
  --baseline-binary /absolute/path/to/baseline/chro-gpui \
  --candidate-binary /absolute/path/to/candidate/chro-gpui \
  --baseline-source <chro-and-vorpal-commit> \
  --candidate-source <chro-and-vorpal-commit> \
  --fixture-template /tmp/chro-metal-fixture/template \
  --repo-template /tmp/chro-metal-fixture/repo \
  --output /tmp/chro-authorized-foreground-run
```

Only after the user grants the foreground measurement window, add `--execute
--foreground-authorized`. Those flags are required together for execution; the
prepared plan is not permission. The output path must be unused and its volume
must have at least 1 GiB free. No build, user profile, or running app/server is
used by this script.
