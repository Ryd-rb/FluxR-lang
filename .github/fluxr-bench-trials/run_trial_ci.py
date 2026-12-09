"""Run one preregistered FluxR suite. Only checked gameplay JSON crosses the guest boundary."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import threading
import time
from types import SimpleNamespace
import zipfile

HERE=Path(__file__).resolve().parent
REPO=HERE.parents[1]
sys.path[:0]=[str(REPO/"tools"),str(REPO/"examples/games/arena/tests"),str(HERE)]
import bench_game_agents as b
from reference_controller import trusted_cases,plan
from coverage_checks import coverage

def dump(path, value):
    with path.open("x",encoding="utf-8") as f:json.dump(value,f,separators=(",",":"),allow_nan=False)

def retire(path):
    inspect=json.loads(path.read_text())
    cid=inspect["Id"]
    assert inspect["Name"].startswith("/fluxr-028-") and len(cid)==64 and all(t in "0123456789abcdef" for t in cid)
    now=json.loads(b.DockerHost.command(["docker","inspect",cid]))[0]
    assert now["Id"]==cid and now["Name"]==inspect["Name"] and not now["State"]["Running"]
    b.DockerHost.command(["docker","rm",cid])

def sample_usage(folder,stop):
    # Keep successful resource samples even if Windows does not expose a process table.
    with (folder/"container-samples.jsonl").open("x",encoding="utf-8") as f:
        while not stop.is_set():
            path=folder/"submission/guest/container-inspect.json"
            if path.exists():
                try:
                    cid=json.loads(path.read_text())["Id"]
                    if len(cid)!=64 or any(c not in "0123456789abcdef" for c in cid):raise ValueError("unexpected id")
                    p=subprocess.run(["docker","stats",cid,"--no-stream","--format","{{json .}}"],capture_output=True,timeout=8)
                    row={"utc_ns":time.time_ns(),"id":cid,"status":p.returncode}
                    if p.returncode==0 and p.stdout.strip():row["stats"]=json.loads(p.stdout)
                except (OSError,ValueError,KeyError,subprocess.TimeoutExpired) as exc:
                    row={"utc_ns":time.time_ns(),"error":type(exc).__name__}
                f.write(json.dumps(row)+"\n")
                f.flush()
            stop.wait(.5)

def run(trial):
    import tomllib
    tmp=Path(os.environ["RUNNER_TEMP"])
    out=tmp/"suite-evidence"
    out.mkdir()
    manifest=tomllib.loads(b.MANIFEST.read_text())
    schedule=next(t for t in manifest["trials"] if t["id"]==trial)
    archive=tmp/"upstream/downloads/FluxR-windows-x64-headless.zip"
    assert b.digest(archive)==manifest["package_sha256"]
    bundle=tmp/"issued-game"
    bundle.mkdir()
    with zipfile.ZipFile(archive) as z:
        assert len(z.infolist())<=2048 and sum(m.file_size for m in z.infolist())<=512*1024**2
        for m in z.infolist():assert (bundle/m.filename).resolve().is_relative_to(bundle)
        z.extractall(bundle)
    b.verify_bundle(bundle,manifest)
    seal_file=HERE/"data/seal.json"
    seal=b.read(seal_file)
    b.verify_seal(seal)
    qual=HERE/"data/qualification.json"
    b.verify_qualification(b.read(qual),manifest)
    bound=b.read(HERE/"data"/trial/"parameters.json")
    assert set(bound)=={"n","m"} and 6<=bound["n"]<=12 and 2<=bound["m"]<=6
    proc=subprocess.run(["docker","pull",manifest["image"]],stdout=subprocess.DEVNULL,stderr=subprocess.PIPE,timeout=700)
    if proc.returncode:raise RuntimeError("pinned image pull failed")
    start=time.time_ns()
    env={k:os.environ.get(k) for k in ["ImageOS","ImageVersion","PROCESSOR_IDENTIFIER","NUMBER_OF_PROCESSORS","RUNNER_OS","RUNNER_ARCH"]}
    dump(out/"controller.json",dict(trial=trial,platform=platform.platform(),python=sys.version,hardware=env,docker=b.DockerHost.command(["docker","version","--format","{{.Server.Version}}"]),source=os.environ["GITHUB_SHA"],run=os.environ["GITHUB_RUN_ID"],start_ns=start))
    ref=out/"reference"
    ref.mkdir()
    b.prepare_control(bundle,ref/"public-control")
    h=b.DockerHost(bundle,ref/"public-control",ref/"guest",manifest)
    try:
        s=b.Session(h)
        barrier=b.execute(s,trusted_cases(bundle,trial),schedule["cache"])
        dump(ref/"barrier.json",barrier)
        ep=plan(s,ref,bound["n"],bound["m"])
        cov=coverage(ep.samples,barrier,bundle)
        dump(ref/"coverage.json",cov)
        if not all(cov.values()):raise RuntimeError("independent reference lacks measured workload coverage")
        if not all(v["passed"] for v in ep.predicates):raise RuntimeError("trusted reference failed")
        s.tools("destroy",expected=s.world)
        h.request("disconnect")
    finally:
        h.close()
        if (ref/"guest/container-finish.json").exists():retire(ref/"guest/container-finish.json")
    # Frozen submissions are obtained as data-only files. No candidate file is an entrypoint.
    args=SimpleNamespace(seal=seal_file,qualification=qual,archive=archive,bundle=bundle,
        a=HERE/"data"/trial/"A.json",b=HERE/"data"/trial/"B.json",plan=ref/"plan.json",
        trial=trial,output=out/"submission",reference=False)
    stop=threading.Event()
    monitor=threading.Thread(target=sample_usage,args=(out,stop),daemon=True)
    monitor.start()
    try:
        record=b.run(args)
    finally:
        stop.set()
        monitor.join(10)
    finish=args.output/"guest/container-finish.json"
    if finish.exists():retire(finish)
    if record.get("status")!="executed_pending_independent_grade":
        raise RuntimeError("candidate execution incomplete: "+str(record.get("error"))[:1024])
    dump(out/"controller-finish.json",dict(finish_ns=time.time_ns(),candidate_execution_sha256=b.digest(args.output/"execution.json"),reference_sha256=b.digest(ref/"expected.json")))

if __name__=="__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("trial",choices=["T1","T2","T3","T4"])
    run(parser.parse_args().trial)
