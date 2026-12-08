"""Measure supplied-compiler process startup and end-to-end warm checks.

Pair with frontend_warm_check_latency for in-process Rust checking. This is a
small-workload observation, not a threshold or a Rust-speed parity claim.
"""
import argparse
import json
import platform
from pathlib import Path
import statistics
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import fluxr

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--compiler", type=Path, required=True)
parser.add_argument("--output", type=Path, required=True)
args = parser.parse_args()
client = fluxr.Frontend(args.compiler)
source = b"fluxr 1\npub main 0 int ret add 1 2"
startup, checks = [], []
for _ in range(5): client.check([("latency.fluxr", source)])
for _ in range(100):
    begin = time.perf_counter()
    result = fluxr.compiler_exchange([str(client.compiler), "version"], b"", 30)
    assert json.loads(result)["language_version"] == 1
    startup.append((time.perf_counter() - begin) * 1000)
    begin = time.perf_counter()
    client.check([("latency.fluxr", source)])
    checks.append((time.perf_counter() - begin) * 1000)
def summary(values):
    return {"mean_ms": statistics.mean(values), "median_ms": statistics.median(values),
            "p95_ms": sorted(values)[94], "samples_ms": values}
report = {"platform": platform.platform(), "python": sys.version, "compiler": client.identity,
          "source": source.decode(), "iterations": 100, "warmups": 5,
          "startup_version_process": summary(startup), "warm_check_process": summary(checks),
          "scope": "debug compiler supplied separately; reused Python client after handshake; includes OS startup, bounded pipe capture/polling, JSON and metadata validation; no bootstrap or native compilation"}
with args.output.open("x", encoding="utf-8") as stream: json.dump(report, stream, indent=2)
print(json.dumps({key: value for key, value in report.items() if key not in {"startup_version_process", "warm_check_process"}}))
print(json.dumps({"startup_mean_ms": statistics.mean(startup), "warm_check_mean_ms": statistics.mean(checks)}))
