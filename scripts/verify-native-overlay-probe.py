#!/usr/bin/env python3
"""Verify an already-running isolated native_overlay_probe (never a chro profile)."""
import argparse
import json
from pathlib import Path
import subprocess
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--state-dir", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--capture", action="store_true")
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    snapshots = {}
    failures = []

    def command(value, label):
        temporary = args.state_dir / "command.tmp"
        temporary.write_text(value)
        temporary.replace(args.state_dir / "command.txt")
        for _ in range(60):
            time.sleep(0.1)
            try:
                status = json.loads((args.state_dir / "status.json").read_text())
            except (FileNotFoundError, json.JSONDecodeError):
                continue
            if status["command"] == value:
                break
        else:
            raise RuntimeError(f"isolated host did not acknowledge {value}")
        time.sleep(0.3)
        status = json.loads((args.state_dir / "status.json").read_text())
        snapshots[label] = status
        (args.output / f"{label}.json").write_text(json.dumps(status, indent=2) + "\n")
        return status

    def check(condition, message):
        if not condition:
            failures.append(message)

    def capture(status, name):
        if args.capture:
            subprocess.run([
                "screencapture", "-x", "-l", str(status["platform"]["window_number"]),
                str(args.output / name),
            ], check=True)

    command("hide", "initial")
    status = command("gpui-focus", "gpui-focus")
    check(status["gpui_logical_focus"] and status["platform"]["gpui_first_responder"],
          "initial GPUI logical and native focus disagree")
    # A first-responder request that AppKit alone makes (as a page script or
    # platform code would) is refused, so GPUI focus still says where keys go.
    status = command("native-responder", "native-responder")
    check(status["responder_accepted"] is False,
          "AppKit made the native WebView first responder without GPUI focus")
    check(status["gpui_logical_focus"] and status["platform"]["gpui_first_responder"],
          "a refused native first-responder request changed GPUI focus or the first responder")
    status = command("gpui-focus", "return-focus")
    check(status["gpui_logical_focus"] and status["platform"]["gpui_first_responder"],
          "returning GPUI focus left the native WebView as first responder")
    status = command("show", "overlay")
    check(status["native_visible"], "opening a popup hid the native document")
    capture(status, "native-popup.png")
    status = command("second-webview", "second-webview")
    check(status["native_visible"] and status["second_visible"], "second native document did not mount")
    capture(status, "native-popup-two-webviews.png")
    command("hide", "empty-overlay")
    # The macOS first-click rule: the probe window is never key (an accessory
    # app whose window opens without focus and is never brought forward), so
    # AppKit does not deliver a press into it. The synthetic press reaches
    # neither the page nor GPUI, and focus stays where it was.
    status = command("native-click", "empty-overlay-click")
    check(status["platform"]["window_key"] is False,
          "the probe window became key; it must stay in the background")
    check(status["page_pressed"] is False,
          "the press reached the page of a window that is not key")
    check(status["gpui_logical_focus"] and status["platform"]["gpui_first_responder"],
          "a press AppKit did not deliver changed GPUI focus or the first responder")
    report = {"passed": not failures, "failures": failures, "snapshots": snapshots}
    (args.output / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"passed": not failures, "failures": failures}, indent=2))
    return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
