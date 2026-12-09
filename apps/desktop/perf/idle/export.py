"""Export CPU/counter evidence, without fixture databases or discovery tokens."""
import argparse
import json
import pathlib
import re

parser = argparse.ArgumentParser()
parser.add_argument("evidence", type=pathlib.Path)
parser.add_argument("output", type=pathlib.Path)
args = parser.parse_args()

rejected = {
    "after-coarse-02": "Lost foreground; activation change and edge frames. Entire run rejected.",
    "after-normal-03": "Clock calibration rejected incorrect process-clock units before measurement. Fixed Mach timebase conversion.",
    "after-normal-04": "Accidentally overlapped after-coarse-03. Entire run rejected; also missing accessible composer focus.",
    "after-coarse-03": "Accidentally overlapped after-normal-04. Entire run rejected.",
    "nav-normal-01": "Loaded composer focus unavailable; no measured intervals.",
    "before-normal-03": "Interrupted before interval output; no results. Not used.",
    "before-normal-04": "Lost foreground before composer focus setup; no measured intervals.",
}
normal = [
    "before-normal-01", "before-normal-02", "after-normal-01", "after-normal-02",
    "after-normal-05", "after-normal-06", "nav-normal-02", "before-normal-05", "nav-normal-03",
]
instrumented = [
    "before-detailed-01", "after-detailed-01", "before-coarse-01", "before-coarse-02",
    "after-coarse-01", "after-coarse-04", "nav-coarse-01",
]
fields = [
    "interval_index", "seconds", "main_thread_cpu_pct", "process_cpu_pct", "idle_fps",
    "root_frames", "window_frames", "display_callbacks", "retained_frames",
    "window_work_ms_per_frame", "edge_frames", "edge_fps", "window_active",
    "window_active_at_start", "activation_changes_during_interval",
    "composer_focused_at_start", "composer_focused_at_end", "fixture_ready",
    "fixture_cardinality", "root_work", "idle_callbacks", "idle_callback_profile",
    "render_cpu_phases", "native_at_start", "invalidation", "region_renders", "error",
]


def clean(value):
    if isinstance(value, dict):
        return {clean(key): clean(item) for key, item in value.items() if key != "address"}
    if isinstance(value, list):
        return [clean(item) for item in value]
    if isinstance(value, str):
        value = re.sub(r"[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}", "fixture-id", value)
        if " | Long transcript performance fixture" in value:
            value = "Fixture project | Long transcript performance fixture"
    return value


captures = {}
for name in normal + instrumented:
    root = args.evidence / name
    if not root.exists():
        raise RuntimeError(f"missing capture: {name}")
    if name in normal:
        intervals = json.loads((root / "normal.json").read_text())
    else:
        intervals = [
            {key: value for key, value in json.loads(path.read_text()).items() if key in fields}
            for path in sorted(root.glob("idle.interval-*.json"))
        ]
        assert len(intervals) == 3, name
    captures[name] = {
        "build": json.loads((root / "build.json").read_text()),
        "kind": "ordinary preview, external OS counters" if name in normal else "instrumented existing idle harness",
        "intervals": intervals,
    }
args.output.write_text(json.dumps(clean({
    "cpu_units": "percent of one CPU core; process excludes the separate embedded server",
    "interval_policy": "All three consecutive five-second intervals retained. Startup/finite-transition intervals are not discarded.",
    "rejected_runs": rejected,
    "captures": captures,
}), indent=2) + "\n")
