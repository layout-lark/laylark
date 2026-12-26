"""Time the native synthetic importer outside the pure crate."""
import json
from pathlib import Path
import statistics
import subprocess
import time

root = Path(__file__).resolve().parents[1]
build = subprocess.check_output(
    ["cargo", "test", "--locked", "-p", "laylark-import", "--lib", "--no-run",
     "--message-format=json"], cwd=root)
binary, = [row["executable"] for row in map(json.loads, build.splitlines())
           if row.get("executable") and row["target"]["name"] == "laylark_import"]


def measure(size):
    start = time.perf_counter_ns()
    out = subprocess.check_output([binary, "--ignored", "--exact", "tests::linear_" + size],
                                  cwd=root)
    assert b"1 passed" in out
    return time.perf_counter_ns() - start


measure("small")
measure("large")
ratios = []
for i in range(7):
    order = ("small", "large") if i % 2 == 0 else ("large", "small")
    times = {s: measure(s) for s in order}
    ratios.append(times["large"] / times["small"])
ratio = statistics.median(ratios)
print(f"L2: 8192 -> 16384 translated rectangles, peak 256: {ratio:.3f}x median of seven pairs")
if ratio > 2.2:
    raise SystemExit("growth exceeded 2.2x")
