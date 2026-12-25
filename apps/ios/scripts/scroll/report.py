"""Summarize six single-finger drags and the following settled interval."""
import math
import statistics
import sys
from pathlib import Path

for path in sys.argv[1:]:
    events = [line.split() for line in Path(path).read_text().splitlines()]
    edges = [e for e in events if e[0] == "T" and e[2] in ("0", "3")]
    if [e[2] for e in edges] != ["0", "3"] * 6:
        raise SystemExit(f"{path} needs six complete drags")
    drags = [(float(a[1]), float(b[1])) for a, b in zip(edges[::2], edges[1::2])]
    frames = [(float(e[1]), float(e[2])) for e in events if e[0] == "F"]
    values = sorted(ms for t, ms in frames if any(a <= t <= b for a, b in drags))
    if not values:
        raise SystemExit(f"{path} has no frames during touch")
    settled = drags[-1][1] + 4
    idle = sum(settled <= t < settled + 40 for t, _ in frames)
    print(path, f"n={len(values)} mean={statistics.mean(values):.3f}ms",
          f"p95={values[math.ceil(.95 * len(values)) - 1]:.3f}ms",
          f"over_16.7={sum(ms > 16.7 for ms in values)} idle={idle}/40s")
