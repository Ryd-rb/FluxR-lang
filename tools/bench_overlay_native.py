"""Measure existing native preview controls with the same checked development binaries."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess
import sys
import time

ROOT=Path(__file__).resolve().parents[1]
APP="crates/fluxr-app-host/Cargo.toml"
GAME="crates/fluxr-game-host/Cargo.toml"


def run(argv, *, env=None, timeout=600):
    result=subprocess.run(argv,cwd=ROOT,env=env,stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE,stderr=subprocess.PIPE,timeout=timeout,
                          text=True,encoding="utf-8",errors="replace")
    if result.returncode:
        raise RuntimeError(result.stdout[-3500:]+result.stderr[-3500:])
    return result.stdout


def binary(manifest,args,name):
    stdout=run(["cargo",*args,"--locked","--manifest-path",manifest,"--message-format=json"])
    records=[json.loads(line) for line in stdout.splitlines() if line.startswith("{")]
    paths=[Path(r["executable"]) for r in records if r.get("reason")=="compiler-artifact" and r.get("executable") and r["target"]["name"]==name]
    if len(paths)!=1:
        raise ValueError(f"{name}: expected one test executable, found {paths}")
    return paths[0]


def distribution(values):
    ordered=sorted(values)
    return dict(n=len(values),p50_ns=statistics.median(ordered),p95_ns=ordered[math.ceil(.95*len(values))-1],
                samples_ns=values)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output",type=Path,required=True)
    parser.add_argument("--samples",type=int,default=9,choices=range(3,31))
    args=parser.parse_args()
    target=os.environ.get("CARGO_TARGET_DIR","")
    if not target or Path(target).resolve().is_relative_to(ROOT) or args.output.resolve().is_relative_to(ROOT):
        raise ValueError("An external Cargo target and output path are required")
    if args.output.exists():
        raise ValueError("Choose a new evidence file")
    app=binary(APP,["test","--no-run","--lib"],"fluxr_app_host")
    game=binary(GAME,["test","--no-run","--bins"],"fluxr-game-host")
    live=binary(GAME,["build","--profile","test","--example","live_patch"],"live_patch")
    values={k:[] for k in ("sql_cancel_to_unwind","game_prepare","game_publish","game_render_submit","game_present_next_frame","live_process")}
    env={**os.environ,"FLUXR_OVERLAY_MEASURE":"1"}
    for _ in range(args.samples):
        sql=run([app,"preview_sql_work_is_cumulative","--nocapture","--test-threads=1"],env=env,timeout=30)
        match=re.search(r"OVERLAY_CANCEL_NS (\d+)",sql)
        if not match or "1 passed" not in sql:
            raise ValueError("SQL trial timing probe did not run")
        values["sql_cancel_to_unwind"].append(int(match.group(1)))
        render=run([game,"active_overlay_step","--ignored","--nocapture","--test-threads=1"],env=env,timeout=30)
        match=re.search(r"OVERLAY_PRESENT_NS (\d+) (\d+)",render)
        if not match or "1 passed" not in render:
            raise ValueError("Rendered frame timing probe did not run")
        values["game_render_submit"].append(int(match.group(1)))
        values["game_present_next_frame"].append(int(match.group(2)))
        start=time.perf_counter_ns()
        process=run([live,ROOT/"crates/fluxr-game-host/examples/live-patch/game.json"],env={**env,"PATH":""},timeout=30)
        values["live_process"].append(time.perf_counter_ns()-start)
        events=[json.loads(line) for line in process.splitlines() if line.startswith("{")]
        if not events[-1]["stale_rejected"] or events[-1]["state"]!={"i64":13}:
            raise ValueError("Preview failed retained-state and stale-frame checks")
        receipt=next(event["decision"] for event in events if "decision" in event)
        if not receipt["accepted"]:
            raise ValueError("Preview was rejected")
        values["game_prepare"].append(int(receipt["preparation_ns"]))
        values["game_publish"].append(int(receipt["publication_ns"]))
    report={"head":run(["git","rev-parse","HEAD"]).strip(),"system":platform.platform(),"machine":platform.machine(),
            "cpu":platform.processor(),"rustc":run(["rustc","-V"]).strip(),"cargo":run(["cargo","-V"]).strip(),
            "profile":"test","cargo_jobs":os.environ.get("CARGO_BUILD_JOBS"),"test_debug":os.environ.get("CARGO_PROFILE_TEST_DEBUG"),
            "incremental":os.environ.get("CARGO_INCREMENTAL"),"instrumentation":"Rust Instant at cancel request, owner return, render submission and next frame; game coordinator receipt phase clocks. Python perf_counter_ns for process wall time.",
            "workloads":"Finite SQL aggregate with synchronised cancellation at first row; active game owner performs one paused step and presents its retained draws; one in-process checked edit with PATH empty.",
            "sampling":"Sequential fresh processes, including first run. Percentiles use median and nearest-rank p95. Wall times include scheduling; no universal budget.",
            "executables":{p.name:hashlib.sha256(p.read_bytes()).hexdigest() for p in (app,game,live)},
            "measurements":{name:distribution(samples) for name,samples in values.items()}}
    with args.output.open("x",encoding="utf-8") as file:
        json.dump(report,file,indent=2)
        file.write("\n")
    print(json.dumps({k:[v["n"],v["p50_ns"],v["p95_ns"]] for k,v in report["measurements"].items()}))


if __name__=="__main__":
    main()
