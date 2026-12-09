Continued the app-side transcript/sidebar work on 2026-12-03 JST. This patch
does not edit `ConversationListView::sync` or its `mode_changed` branch, so it
can coexist with the separately planned measured-height handoff. No Vorpal
files or dependency revisions were changed; the preview comparison remains on
Vorpal `1abd02a9`.

**Caller evidence.** The preceding real-input capture still showed about
43 sidebar model notifications during 12 seconds of transcript scrolling.
Attached LLDB only to an isolated preview copy, 4.5 seconds into the existing
native scroll scenario, with an `App::notify` symbol breakpoint capped at
400 hits. The breakpoint callback recorded caller stacks, then removed the
breakpoint and detached. No debugger-based CPU or FPS is used for comparison.
Full stacks and binary provenance are in
[fanout-notify-trace.json](fanout-notify-trace.json).

| Notify source | Hits |
|---|---:|
| GPUI list wheel-input listener | 169 |
| GPUI `StateInner::scroll` during list prepaint | 162 |
| Typed `RegionInvalidation` subscribers | 44 |
| Transcript navigation-rail scroll/animation updates | 9 |
| Request measurement callback | 3 |
| `record_thinking_step_height` | 3 |
| `record_thinking_detail_height` | 3 |
| ConversationListView's legacy root observer | 4 |
| Native next-frame callback | 2 |
| `set_message_action_hover` | 1 |
| **Total** | **400** |

The two GPUI scroll sources occur while real input/momentum is active. Their
331 hits are not evidence of an idle loop. The measured app-side issue is
that request/step/detail measurements and action hover called root
`Context<ChroShell>::notify`. The shell's self-observer translates that into
`RegionInvalidation { all: true }`, so a local transcript presentation change
invalidates sidebar, docks, chrome and unrelated regions too.

The trace harness exited nonzero after the UI finished: its owned-server
command identity was no longer present at cleanup, and the ownership guard
prevented signaling a mismatched process. A subsequent PID-only lookup found
no process. Caller evidence remains usable; timing from that entire debugger
run is excluded. No other app/server was signaled.

**Change.** Commit `bd7c671f` gives these presentation updates the same typed
region-publication path used by other scoped model changes. The request
measurement callback, thinking step/detail measurement methods, and message
action hover now publish only `Region::Transcript` keys. Hover retirement and
the thinking disclosure's finite transition start/retirement use the same
path. Existing thresholds, state writes, generations, durations and animation
frame demand are unchanged.

ConversationListView also subscribes to its transcript's typed invalidation;
this matters because an unchanged row-content snapshot can still gain a
measured disclosure affordance or change hover presentation. The shared
presentation maps belong to a shell, so all of that shell's bound transcript
views receive the update. Work is proportional to bound views on an actual
presentation change, not a scan of transcript entries per frame. Unbound
initial/legacy content retains its conservative root-notification fallback.

`root_work.changed()` is preserved for local data/accessibility preparation.
Accessible controls and bounds still update. This is a notification ownership
change, not a reduction in input polling, model update rate or accessibility
features. Source edits are confined to `shell/regions.rs`, the conversation
view's subscription setup and presentation methods, and `request_fold.rs`.

**Tests and gates.** The new GPUI cached-view test publishes four transcript
presentation changes and verifies four transcript updates with zero sibling
sidebar rebuilds. It was run red using the existing all-region semantics:
sidebar render count was 5 instead of 1 (job `20261203-004535-7716`). With
scoped publication it passes along with all desktop tests: **1,256 passed,
2 intentionally ignored** (`20261203-004926-9736`). Existing global appearance
invalidation and region-boundary tests also remain green.

Desktop all-target clippy with `-D warnings` passed
(`20261203-005031-10207`); Spark fmt check passed. Preview build passed
(`20261203-005119-10637`). An intermediate compile caught an attempt to access
the conversation module's private view registry from its sibling module; the
publisher lives in the conversation module now. No workspace-wide gate success
is claimed: the previously reported default build-image CMake blocker remains.
No packages were installed on Spark.

**Matched Mac preview captures.** Used the same synthetic long transcript and
busy sidebar/tree fixture on the same Mac as the preceding report: 4,801
entries / 8,501 transcript rows, 2,049 tasks / 2,056 sidebar rows, 8,259 file
tree rows and 64 expanded directories. Both copies were active/key with the
composer focused, at 1,384×1,006 logical pixels / 2× scale / 120 Hz maximum.
The baseline is production-equivalent to `d5dbf181` (`7cc0f17c` executable),
the final build is `bd7c671f`. Binary hashes and all phase counters are in
[transcript-notification-results.json](transcript-notification-results.json).

Copies were run serially with the same native inputs: 60 wheel events at
20 Hz, followed by 360 trackpad, 360 momentum and 360 reverse events at 120 Hz,
about three seconds per phase. The input sender guards foreground ownership
per event. All phases had nonzero scroll travel, zero activation changes and
zero CPU-clock failures. The entire four-phase interval is included, including
the first phase's initial feed/presentation work. No frames were capped or
features/animations disabled, and the user's running app/server were untouched.

| About 12 seconds of native scrolling | Before | After |
|---|---:|---:|
| Main-thread CPU, percent of one core | 54.05% | 51.91% |
| Whole UI process CPU, separate server excluded | 66.96% | 64.22% |
| FPS | 118.54 | 117.81 |
| Scene production wall ms/frame | 2.26 | 2.15 |
| Sidebar model notifications | 85 | 19 |
| Sidebar renders | 78 | 19 |
| Shell renders | 1,419 | 1,412 |
| Root preparations | 90 | 53 |
| Accessibility publications | 1,094 | 1,089 |
| List row layouts / repeated layouts | 79 / 10 | 79 / 10 |
| Scene-production share of all main CPU | 46.50% | 45.57% |
| Renderer/submit share of all main CPU | 42.38% | 44.40% |

The final draw-only split is 50.65% app scene production / 49.35% renderer.
The remainder of main CPU lies outside those two timed boundaries. Graphite
is contained in the renderer share. This is one paired capture, so the modest
CPU difference is not presented as a statistically established improvement.
The structural effect is visible directly in the cached sidebar counts:

| Phase | Main CPU before / after | Sidebar renders before / after |
|---|---:|---:|
| Wheel | 48.91% / 41.74% | 55 / 19 |
| Trackpad | 60.73% / 57.27% | 18 / 0 |
| Momentum | 51.69% / 52.40% | 3 / 0 |
| Reverse | 54.91% / 56.31% | 2 / 0 |

Notification counts are interval totals; per-phase render counts show all 19
remaining sidebar renders occur in the first wheel phase. Those remaining
first-phase publications are not fully caller-attributed by the late-attached
trace and are not silently subtracted from the result. Feed/initial finite
presentation is a candidate to test, not an established explanation. Settled
trackpad/momentum/reverse scrolling no longer rebuilds the sidebar. Root
ancestor traversal remains near display rate during input and is still an
app-side cost; this fix does not claim to remove it. Accessible geometry still
publishes while visible row bounds move.

**Ordinary idle recheck.** A separate final preview launch used `--normal`,
which removes every `CHRO_*` and render-profiling variable from the app and
uses the independent libproc observer. Loaded-composer AX focus and the same
three-second settlement were followed by three consecutive five-second
intervals. All 49 foreground checks per interval passed. CPU clocks calibrated
within 2.1 microseconds, and the focused role was `AXTextArea`.

| Interval | Main CPU | Whole UI process CPU |
|---:|---:|---:|
| 0 | 1.48% | 3.07% |
| 1 | 1.39% | 2.91% |
| 2 | 1.43% | 2.94% |

All intervals are below 5%. This confirms the isolated large-fixture case,
not the user's live real-data profile. No new running-session or Linux capture
was taken in this continuation. Next app-side measurements should attribute
the remaining first-phase root publications, then compare the root traversal
and scroll costs on the separately owned GPUI reference port. Its height-hint
handoff and renderer work remain outside this patch.
