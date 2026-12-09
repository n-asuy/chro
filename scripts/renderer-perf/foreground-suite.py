#!/usr/bin/env python3
"""Plan the matched foreground suite; launch only after explicit authorization."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def plan(args):
    jobs = []
    for repeat in (1, 2):
        order = ("baseline", "candidate") if repeat == 1 else ("candidate", "baseline")
        for scenario in ("idle", "running", "interaction", "momentum"):
            for kind in order:
                jobs.append({
                    "label": f"r{repeat}-{kind}-{scenario}",
                    "scenario": scenario,
                    "kind": kind,
                    "duration_ms": 30000 if scenario == "interaction" else 20000,
                    "intervals": 1 if scenario == "interaction" else 3,
                    "warmup_intervals": 0 if scenario == "interaction" else 1,
                })
    return {
        "expected_screen_minutes": "15–20",
        "ordering": "two matched rounds; baseline/candidate then candidate/baseline",
        "baseline": {"binary": str(args.baseline_binary), "source": args.baseline_source,
                     "sha256": sha256(args.baseline_binary)},
        "candidate": {"binary": str(args.candidate_binary), "source": args.candidate_source,
                      "sha256": sha256(args.candidate_binary)},
        "fixture_template": str(args.fixture_template),
        "repo_template": str(args.repo_template),
        "output": str(args.output),
        "jobs": jobs,
    }


def qualify(run, job):
    qualifications = json.loads((run / "qualification.json").read_text())
    if not qualifications or not all(q["eligible_cpu_measurement"] for q in qualifications):
        raise RuntimeError(f"{run.name}: rejected interval; stopping without refocusing/retrying")
    activation = json.loads((run / "activation.json").read_text())
    if not activation.get("setup_click", {}).get("delivered"):
        raise RuntimeError(f"{run.name}: owned composer setup click was not delivered")
    if job["scenario"] == "interaction":
        report = json.loads((run / "idle.json").read_text())
        phases = report["interaction_cases"]
        expected = {"sidebar-hover", "transcript-hover", "transcript-scroll", "composer-typing",
                    "sidebar-scroll", "file-tree-hover", "file-tree-scroll"}
        if {p["phase"] for p in phases} != expected or any(p["delivered"] <= 0 for p in phases):
            raise RuntimeError(f"{run.name}: missing interaction phase/input delivery")
    if job["scenario"] == "momentum":
        momentum = json.loads((run / "momentum.json").read_text())
        if momentum["events"] <= 0 or momentum["momentum_events"] <= 0:
            raise RuntimeError(f"{run.name}: no momentum events delivered")
    return qualifications


def measured_totals(run, job, qualifications):
    reports = [json.loads((run / q["report"]).read_text()) for q in qualifications]
    reports = reports[job["warmup_intervals"]:]
    for report in reports:
        if report["render_cpu_phases"]["clock_failures"]:
            raise RuntimeError(f"{run.name}: renderer CPU clock sample failed")
    return {
        "seconds": sum(r["seconds"] for r in reports),
        "presentations": sum(r["render_cpu_phases"]["presentations"] for r in reports),
        "main_cpu_ms": sum(r["main_thread_cpu_pct"] * r["seconds"] * 10 for r in reports),
        "renderer_cpu_ms": sum(r["render_cpu_phases"]["renderer_cpu_ms"] for r in reports),
        "graphite_calls": sum(r["render_cpu_phases"]["graphite_calls"] for r in reports),
    }


def comparison(results):
    rows = []
    for scenario in ("idle", "running", "interaction", "momentum"):
        for kind in ("baseline", "candidate"):
            selected = [r["measured_totals"] for r in results
                        if r["scenario"] == scenario and r["kind"] == kind]
            totals = {k: sum(r[k] for r in selected) for k in selected[0]}
            seconds, presents = totals["seconds"], totals["presentations"]
            main, renderer = totals["main_cpu_ms"], totals["renderer_cpu_ms"]
            rows.append({"scenario": scenario, "kind": kind, **totals,
                         "main_cpu_pct": main / seconds / 10,
                         "app_cpu_pct": (main-renderer) / seconds / 10,
                         "renderer_cpu_pct": renderer / seconds / 10,
                         "fps": presents / seconds,
                         "main_cpu_ms_per_present": main / presents if presents else None,
                         "renderer_cpu_ms_per_present": renderer / presents if presents else None})
    return rows


def run_job(command, env, log):
    process = subprocess.Popen(command, env=env, stdout=log, stderr=subprocess.STDOUT)

    def interrupted(number, _):
        raise SystemExit(128 + number)

    previous = {s: signal.signal(s, interrupted) for s in (signal.SIGINT, signal.SIGTERM)}
    try:
        return process.wait()
    finally:
        try:
            if process.poll() is None:
                # Let runner's finally block close only its validated owned processes.
                process.send_signal(signal.SIGINT)
                process.wait(timeout=15)
        finally:
            for number, handler in previous.items():
                signal.signal(number, handler)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-binary", type=Path, required=True)
    parser.add_argument("--candidate-binary", type=Path, required=True)
    parser.add_argument("--baseline-source", required=True)
    parser.add_argument("--candidate-source", required=True)
    parser.add_argument("--fixture-template", type=Path, required=True)
    parser.add_argument("--repo-template", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--execute", action="store_true", help="otherwise print the plan without launching")
    parser.add_argument("--foreground-authorized", action="store_true",
                        help="use only after the user explicitly grants the foreground window")
    args = parser.parse_args()
    if args.execute and not args.foreground_authorized:
        parser.error("execution requires the user's foreground permission and --foreground-authorized")
    for name in ("baseline_binary", "candidate_binary", "fixture_template", "repo_template"):
        value = getattr(args, name).resolve(strict=True)
        setattr(args, name, value)
    args.output = args.output.absolute()
    manifest = plan(args)
    if not args.execute:
        print(json.dumps(manifest, indent=2))
        return 0
    if args.output.exists():
        parser.error("output must not already exist; raw measurements are never overwritten")
    ancestor = args.output.parent
    while not ancestor.exists():
        ancestor = ancestor.parent
    if shutil.disk_usage(ancestor).free < 1024 ** 3:
        parser.error("the output volume needs at least 1 GiB free for isolated profiles and evidence")
    if any(os.environ.get(k) for k in ("GPUI_METAL_IDLE_TRACE", "CHRO_PERF_FRAME_TRACE",
                                     "GPUI_PAINT_SCENE_AUDIT_DIR")):
        parser.error("remove diagnostic instrumentation variables before the CPU suite")
    args.output.mkdir(parents=True)
    (args.output / "plan.json").write_text(json.dumps(manifest, indent=2) + "\n")
    env = os.environ.copy()
    env.update(CHRO_PERF_ROOT=str(args.output / "runs"),
               CHRO_PERF_FIXTURE_TEMPLATE=str(args.fixture_template),
               CHRO_PERF_REPO_TEMPLATE=str(args.repo_template), GPUI_PROFILE_RENDER_PHASES="1")
    runner = Path(__file__).with_name("runner.py")
    results = []
    started = time.monotonic()
    for job in manifest["jobs"]:
        build = manifest[job["kind"]]
        if sha256(Path(build["binary"])) != build["sha256"]:
            raise RuntimeError(f"{job['label']}: binary changed before launch")
        env["CHRO_PERF_SOURCE_LABEL"] = build["source"]
        command = [sys.executable, str(runner), "measure", build["binary"], job["label"],
                   "--bundle", "--activate-native", "--setup-ax-raise", "--setup-native-click",
                   "--screenshot", "--duration-ms", str(job["duration_ms"]),
                   "--intervals", str(job["intervals"])]
        if job["scenario"] != "idle":
            command.append("--" + job["scenario"])
        print(f"Starting {job['label']} ({(time.monotonic()-started)/60:.1f} minutes)", flush=True)
        with (args.output / (job["label"] + ".log")).open("w") as log:
            result = run_job(command, env, log)
        if result:
            raise RuntimeError(f"{job['label']}: runner exited {result}; see its log")
        run = args.output / "runs" / job["label"]
        qualifications = qualify(run, job)
        actual = json.loads((run / "build.json").read_text())
        if actual["sha256"] != build["sha256"]:
            raise RuntimeError(f"{job['label']}: binary changed during the suite")
        results.append({**job, "qualifications": qualifications,
                        "measured_totals": measured_totals(run, job, qualifications)})
        (args.output / "completed.json").write_text(json.dumps(results, indent=2) + "\n")
    (args.output / "comparison.json").write_text(json.dumps(comparison(results), indent=2) + "\n")
    print(f"Finished {len(results)} runs in {(time.monotonic()-started)/60:.1f} minutes", flush=True)
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (RuntimeError, OSError) as error:
        print(str(error), file=sys.stderr)
        raise SystemExit(1)
