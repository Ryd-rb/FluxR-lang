"""Measure loopback view construction, JSON serialization, transfer and decoding."""
import argparse
import http.client
import json
from pathlib import Path
import re
import statistics
import subprocess
import time


def measure(binary, samples):
    child = subprocess.Popen([str(binary.resolve())], stderr=subprocess.PIPE, text=True)
    try:
        banner = child.stderr.readline()
        match = re.search(r"http://127\.0\.0\.1:(\d+)/", banner)
        if not match:
            raise RuntimeError(f"Depth feed startup failed: {banner}")
        client = http.client.HTTPConnection("127.0.0.1", int(match[1]), timeout=10)
        def request(method, path, body=None):
            data = None if body is None else json.dumps(body)
            client.request(method, path, data, {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"})
            response = client.getresponse()
            raw = response.read()
            if response.status != 200:
                raise RuntimeError((response.status, raw[:200]))
            return json.loads(raw), len(raw)

        def tool(name, args):
            obj, _ = request("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}})
            return obj["result"]

        for count in (1000, 50_000_000):
            for attempt in range(10):
                revision, _ = request("GET", "/revision")
                result = tool("ui_apply", {"expected_revision": revision["revision"], "edits": [
                    {"op": "resize_rows", "id": "depth", "row_count": count},
                    {"op": "update", "id": "depth", "patch": {"style": {"height": 420, "scroll_row": count - 30}}},
                ]})
                if not result["isError"]:
                    break
            else:
                raise RuntimeError(result)
            times, lengths = [], []
            for i in range(samples + 10):
                start = time.perf_counter_ns()
                view, length = request("GET", "/state?width=1280&height=720")
                elapsed = (time.perf_counter_ns() - start) / 1e6
                rows = view["rows"]["depth"]
                if not 1 <= len(rows) <= 24 or int(rows[0]["index"]) < count - 35:
                    raise RuntimeError("Unexpected virtual range")
                if any(row["value"][0] != row["index"] for row in rows):
                    raise RuntimeError("Provider returned the wrong depth level")
                if i >= 10:
                    times.append(elapsed)
                    lengths.append(length)
            info = tool("ui_inspect", {"id": "depth"})
            if json.loads(info["content"][0]["text"])["cached_rows"] != 0:
                raise RuntimeError("Lazy source unexpectedly materialized in the document")
            print(json.dumps({"logical_rows": count, "visible_rows": len(rows), "cached_rows": 0,
                "samples": samples, "warmup": 10, "median_ms": round(statistics.median(times), 4),
                "p95_ms": round(sorted(times)[(95 * samples + 99)//100 - 1], 4),
                "max_response_bytes": max(lengths)}))
        client.close()
    finally:
        child.terminate()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=5)
        child.stderr.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--samples", type=int, default=200)
    args = parser.parse_args()
    if not 1 <= args.samples <= 10000:
        parser.error("--samples must be between 1 and 10000")
    measure(args.binary, args.samples)
