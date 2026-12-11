"""Measure semantic scroll submission to native layout acknowledgement on a local window."""
import argparse
import http.client
import json
import os
from pathlib import Path
import queue
import re
import statistics
import subprocess
import threading
import time

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("sample", type=Path)
    parser.add_argument("--steps", type=int, default=128)
    parser.add_argument("--warmup", type=int, default=16)
    args = parser.parse_args()
    if not 1 <= args.steps <= 10000 or not 1 <= args.warmup <= 1000:
        parser.error("steps must be 1..10000 and warmup 1..1000")
    process = subprocess.Popen([str(args.binary.resolve()), "ui-native", str(args.sample.resolve()), "0"],
        env=dict(os.environ, FLUXR_UI_TRACE="1"), stderr=subprocess.PIPE, text=True,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    log = queue.Queue()
    def read():
        for line in process.stderr:
            log.put(line)
        log.put(None)
    threading.Thread(target=read, daemon=True).start()
    def until(pattern):
        deadline = time.monotonic() + 15
        while True:
            line = log.get(timeout=max(0.01, deadline - time.monotonic()))
            if line is None:
                raise RuntimeError("native host exited")
            if match := re.search(pattern, line):
                return match
            if time.monotonic() >= deadline:
                raise TimeoutError(pattern)
    connection = None
    try:
        port = int(until(r"Browser  http://127\.0\.0\.1:(\d+)")[1])
        until(r"Native layout revision 0 at ")
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        latency = []
        for i in range(args.steps + args.warmup):
            t = time.perf_counter_ns()
            slot = i % 24
            value = (slot + 1 if slot < 12 else 23 - slot) * 32
            event = dict(expected_revision=i, id="trading-desk", event="scroll", value=value)
            connection.request("POST", "/event", json.dumps(event), {"Content-Type":"application/json"})
            response = connection.getresponse()
            result = json.loads(response.read())
            if response.status != 200 or result["revision"] != i + 1:
                raise RuntimeError(result)
            until(rf"Native layout revision {i + 1} at ")
            if i >= args.warmup:
                latency.append((time.perf_counter_ns() - t) / 1e6)
        ordered = sorted(latency)
        print(json.dumps(dict(samples=len(ordered), warmup=args.warmup,
            metric="scroll POST to native layout acknowledgement (ms)",
            median=statistics.median(ordered), p95=ordered[(95*len(ordered)-1)//100],
            average=statistics.mean(ordered))))
    finally:
        if connection:
            connection.close()
        process.terminate()
        try:
            process.wait(5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(5)
        process.stderr.close()

if __name__ == "__main__":
    main()
