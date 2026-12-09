"""Bounded development overlay benchmarks; all outputs must be external.

Runs real admitted WASM under Node and the production Python loopback server.
No renderer/browser automation, image checks, native build or timing budgets.
"""
from __future__ import annotations
import argparse
import cProfile
import copy
import faulthandler
import ctypes
import hashlib
import http.client
import json
import os
from pathlib import Path
import platform
import pstats
import socket
import statistics
import subprocess
import sys
import threading
import time
import tracemalloc
from concurrent.futures import ThreadPoolExecutor

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))
from tools.overlay_web import OverlayServer, Handler
from tools import overlay_protocol

FIXTURES = ROOT / "schemas/fixtures/development-overlay-v2"

def fixture(name):
    return json.loads((FIXTURES / f"{name}.json").read_text(encoding="utf-8"))

def distribution(values):
    ordered = sorted(values)
    import math
    return {"n": len(values), "unit": "ms", "p50": ordered[math.ceil(.5*len(values))-1],
            "p95": ordered[math.ceil(.95*len(values))-1], "min": min(values), "max": max(values),
            "mean": statistics.mean(values), "samples": values}

def memory(label):
    current, peak = tracemalloc.get_traced_memory()
    result = {"label": label, "python_traced_current": current, "python_traced_peak": peak}
    if os.name == "nt":
        from ctypes import wintypes
        class Counters(ctypes.Structure):
            _fields_ = [("cb",wintypes.DWORD),("PageFaultCount",wintypes.DWORD)] + [(name,ctypes.c_size_t) for name in (
                "PeakWorkingSetSize","WorkingSetSize","QuotaPeakPagedPoolUsage","QuotaPagedPoolUsage",
                "QuotaPeakNonPagedPoolUsage","QuotaNonPagedPoolUsage","PagefileUsage","PeakPagefileUsage","PrivateUsage")]
        counters = Counters(); counters.cb = ctypes.sizeof(counters)
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.GetCurrentProcess.restype = wintypes.HANDLE
        psapi = ctypes.WinDLL("psapi", use_last_error=True)
        psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE,ctypes.POINTER(Counters),wintypes.DWORD]
        if psapi.GetProcessMemoryInfo(kernel.GetCurrentProcess(),ctypes.byref(counters),counters.cb):
            result.update(rss_bytes=counters.WorkingSetSize,private_bytes=counters.PrivateUsage)
        else:
            result["rss_error"] = ctypes.get_last_error()
    else:
        import resource
        result["max_rss_platform_units"] = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    return result

def http_campaign(out, config, profiled=False):
    storage = out / "sessions"; storage.mkdir()
    server = OverlayServer(ROOT/"web",storage,{},0,False)
    request_log = (out/"http.log").open("w", encoding="utf-8")
    # Keep successful request logs out of the measured interactive shell.
    def log_message(handler, format, *args):
        request_log.write((format % args) + "\n")
    server.RequestHandlerClass = type("BenchmarkHandler", (Handler,), {"log_message":log_message})
    thread = threading.Thread(target=lambda:server.serve_forever(poll_interval=.01),name="overlay-benchmark")
    thread.start(); origin=f"http://127.0.0.1:{server.server_port}"
    metrics, checks, memories = {}, {}, []
    tracemalloc.start()
    campaign_deadline=time.monotonic()+30
    def request(method, route, body=None):
        if time.monotonic()>campaign_deadline:raise TimeoutError("30-second HTTP campaign budget exceeded")
        conn=http.client.HTTPConnection("127.0.0.1",server.server_port,timeout=4)
        try:
            conn.request(method,"/__fluxr/"+route,None if body is None else json.dumps(body).encode("utf-8"),
                         {"Origin":origin,"Content-Type":"application/json"})
            response=conn.getresponse();data=response.read()
            return response.status,json.loads(data) if data else None
        finally: conn.close()
    def measure(name,run,n=None):
        for _ in range(config["warmup"]):run()
        values=[]
        for _ in range(n or config["samples"]):
            start=time.perf_counter_ns();run();values.append((time.perf_counter_ns()-start)/1e6)
        metrics[name]=distribution(values)
    caps=fixture("capabilities")
    def open_session():
        status,info=request("POST","v2/session",caps);assert status==200,(status,info);return info
    def report(info,n):
        value=fixture("report");value.update(session=info["session"],report=n,host=caps["host"])
        return value
    idle=[]
    try:
        memories.append(memory("server_started"))
        measure("loopback_config_no_idle",lambda:assert_status(request("GET","config"),200))
        for _ in range(config["idle_connections"]):idle.append(socket.create_connection(("127.0.0.1",server.server_port),timeout=2))
        wait_until(lambda:server.active_handlers>=len(idle),2)
        measure("loopback_config_with_4_idle",lambda:assert_status(request("GET","config"),200))
        checks["idle_clients"]={"idle":len(idle),"max_handlers":server.MAX_HANDLERS,"active":server.active_handlers}
        for connection in idle:connection.close()
        idle=[];wait_until(lambda:server.active_handlers==0,2)
        info=open_session();session=info["session"]
        value=report(info,1)
        start=time.perf_counter_ns();status,info=request("POST",f"v2/{session}/report",value)
        metrics["loopback_first_report"] = distribution([(time.perf_counter_ns()-start)/1e6]);assert status==200,info
        measure("loopback_report_identical_retry",lambda:assert_status(request("POST",f"v2/{session}/report",value),200))
        # Distinguish envelope admission and receipt publication from application
        # activation: Python has no authority to execute a Scene or native game.
        req=fixture("request-module-source");req.update(session=session,report=1,attempt=info["attempt"],candidate=info["candidate"],expected_code=value["code"])
        start=time.perf_counter_ns();status,data=request("POST",f"v2/{session}/preview",req)
        metrics["loopback_request_admission"]=distribution([(time.perf_counter_ns()-start)/1e6]);assert status==200,data
        measure("loopback_pending_delivery",lambda:assert_status(request("GET",f"v2/{session}/preview"),200))
        receipt={"schema":"fluxr-development-receipt-v2",**{key:req[key] for key in ("session","report","attempt","candidate","payload_sha256")},
                 "phase":"activated","accepted":True,"code":value["code"],"presentation":None,"error":None,"warnings":[],"duplicate":False}
        start=time.perf_counter_ns();status,info=request("POST",f"v2/{session}/receipt",receipt)
        metrics["loopback_receipt_publication"]=distribution([(time.perf_counter_ns()-start)/1e6]);assert status==200,info
        measure("loopback_receipt_identical_retry",lambda:assert_status(request("POST",f"v2/{session}/receipt",receipt),200))
        stale=copy.deepcopy(req);stale.update(attempt=info["attempt"],candidate=info["candidate"]);stale["expected_code"]["generation"]+=1
        measure("loopback_stale_admission",lambda:assert_status(request("POST",f"v2/{session}/preview",stale),409))
        # Real maximum retained report count; no eviction is claimed by this API.
        cycle_times=[]
        for n in range(2,config["retained_reports"]+1):
            value_n=report(info,n)
            assert_status(request("POST",f"v2/{session}/report",value_n),200)
            candidate=copy.deepcopy(req);candidate.update(report=n,attempt=info["attempt"],candidate=info["candidate"])
            start=time.perf_counter_ns();assert_status(request("POST",f"v2/{session}/preview",candidate),200)
            completed=copy.deepcopy(receipt);completed.update(**{key:candidate[key] for key in ("report","attempt","candidate")})
            if n%2==0:completed.update(phase="rejected",accepted=False,code=None,error={"code":"validation","message":"benchmark rejected candidate"})
            status,info=request("POST",f"v2/{session}/receipt",completed);assert status==200,info
            cycle_times.append((time.perf_counter_ns()-start)/1e6)
        metrics["loopback_admission_receipt_cycles"]=distribution(cycle_times)
        status,activity=request("GET",f"v2/{session}/activity");assert status==200
        assert activity["reports"]==config["retained_reports"]
        assert activity["receipts"]==config["retained_reports"]
        assert_status(request("POST",f"v2/{session}/report",report(info,config["retained_reports"]+1)),409)
        checks["report_retention"]={"reports":activity["reports"],"receipts":activity["receipts"],"capacity_rejected":True,"includes_rejected_receipts":True}
        memories.append(memory("full_report_history"))
        delayed=open_session(); delayed_report=report(delayed,1)
        original=server.v2.publish;delay_seconds=config["http_delay_ms"]/1000
        def publisher(path,value):
            if path.parent.name==delayed["session"]:time.sleep(delay_seconds)
            return original(path,value)
        server.v2.publish=publisher
        start=time.perf_counter_ns();assert_status(request("POST",f"v2/{delayed['session']}/report",delayed_report),200)
        delayed_ms=(time.perf_counter_ns()-start)/1e6
        assert delayed_ms>=config["http_delay_ms"]*.9
        metrics["positive_control_delayed_publish"]=distribution([delayed_ms])
        server.v2.publish=original
        checks["positive_delay"]={"injected_ms":config["http_delay_ms"],"observed_ms":delayed_ms}
        # Capacity guard positive control and explicit deallocation/expiry.
        names=[session,delayed["session"]]
        for _ in range(config["retained_sessions"]-len(names)):names.append(open_session()["session"])
        assert len(server.v2.sessions)==config["retained_sessions"]
        assert_status(request("POST","v2/session",caps),409)
        memories.append(memory("full_session_registry"))
        checks["session_retention"]={"retained":len(server.v2.sessions),"maximum":overlay_protocol.RETAIN,"next_rejected":True}
        close_values=[]
        for name in names:
            start=time.perf_counter_ns();assert_status(request("POST",f"v2/{name}/close",{}),200);close_values.append((time.perf_counter_ns()-start)/1e6)
        metrics["loopback_session_close"]=distribution(close_values)
        assert not server.v2.sessions
        assert_status(request("GET",f"v2/{session}/activity"),410)
        checks["expiry"]={"registry_after_close":len(server.v2.sessions),"closed_activity_status":410,"evidence_files_preserved":len(list(storage.rglob('*.json')))}
        memories.append(memory("closed_registry_evidence_files_retained"))
        # A controlled blocked publication must not serialize another session.
        first,second=open_session(),open_session();entered=threading.Event();release=threading.Event()
        def blocked(path,value):
            if path.parent.name==first["session"] and path.name=="report-1.json":
                entered.set();assert release.wait(2),"publication barrier timed out"
            return original(path,value)
        server.v2.publish=blocked
        with ThreadPoolExecutor(max_workers=1) as pool:
            pending=pool.submit(request,"POST",f"v2/{first['session']}/report",report(first,1))
            assert entered.wait(1)
            start=time.perf_counter_ns();assert_status(request("GET",f"v2/{second['session']}/activity"),200)
            metrics["unrelated_session_during_blocked_publish"]=distribution([(time.perf_counter_ns()-start)/1e6])
            release.set();assert_status(pending.result(3),200)
        server.v2.publish=original
        for name in (first["session"],second["session"]):assert_status(request("POST",f"v2/{name}/close",{}),200)
        # Observe shutdown/join with pending reads. Do not assume socket shutdown
        # interrupts a Windows buffered receive before its four-second deadline.
        for _ in range(config["idle_connections"]):idle.append(socket.create_connection(("127.0.0.1",server.server_port),timeout=2))
        wait_until(lambda:server.active_handlers>=len(idle),2)
    finally:
        start=time.perf_counter_ns();server.shutdown();shutdown_api_ms=(time.perf_counter_ns()-start)/1e6
        thread.join(3);close_start=time.perf_counter_ns()
        close_profile=cProfile.Profile() if profiled else None
        stack_file=(out/"shutdown-threads.log").open("w",encoding="utf-8") if profiled else None
        if stack_file:faulthandler.dump_traceback_later(.25,file=stack_file)
        if close_profile:close_profile.enable()
        try:server.server_close()
        finally:
            if close_profile:
                close_profile.disable();close_profile.dump_stats(str(out/"shutdown.pstats"))
                with (out/"shutdown-profile.txt").open("w",encoding="utf-8") as file:pstats.Stats(close_profile,stream=file).sort_stats("cumulative").print_stats(16)
            if stack_file:faulthandler.cancel_dump_traceback_later();stack_file.close()
        shutdown_ms=(time.perf_counter_ns()-start)/1e6
        metrics["shutdown_api"]=distribution([shutdown_api_ms])
        metrics["server_close_join_handlers"]=distribution([(time.perf_counter_ns()-close_start)/1e6])
        for connection in idle:connection.close()
        assert not thread.is_alive();assert server.active_handlers==0
        metrics["shutdown_with_idle_handlers"]=distribution([shutdown_ms])
        checks["shutdown"]={"active_handlers":server.active_handlers,"thread_joined":not thread.is_alive()}
        memories.append(memory("server_closed"));tracemalloc.stop();request_log.close()
    return {"format":"fluxr-overlay-loopback-benchmark-v1","metrics":metrics,"checks":checks,"memory":memories,
            "scope":"production Python HTTP/validation/publication; no application activation or native rendering",
            "method":{"clock":"perf_counter_ns converted to ms","warmup_excluded":config["warmup"],"instrumentation":"tracemalloc enabled for all compared HTTP cases","body_timeout_seconds":4}}

def assert_status(reply,expected):
    assert reply[0]==expected,(expected,reply)
    return reply

def wait_until(predicate,seconds):
    until=time.monotonic()+seconds
    while not predicate():
        if time.monotonic()>=until:raise TimeoutError("bounded server readiness wait")
        time.sleep(.001)

def python_profile(out):
    def workload():
        value=fixture("report")
        for _ in range(100):overlay_protocol.validate(value,"report");overlay_protocol.encoded(value)
    profile=cProfile.Profile();profile.runcall(workload);profile.dump_stats(str(out/"python-validation.pstats"))
    with (out/"python-profile.txt").open("w",encoding="utf-8") as file:pstats.Stats(profile,stream=file).sort_stats("cumulative").print_stats(20)

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out",type=Path,required=True);parser.add_argument("--wasm",type=Path,required=True)
    parser.add_argument("--smoke",action="store_true");parser.add_argument("--profile",action="store_true")
    options=parser.parse_args();out=options.out.resolve();wasm=options.wasm.resolve()
    if not options.out.is_absolute() or out==ROOT or out.is_relative_to(ROOT):parser.error("--out must be absolute and external to checkout")
    if (out/"results.json").exists():parser.error("use a fresh evidence directory; existing results are immutable")
    out.mkdir(parents=True,exist_ok=True)
    config=json.loads((ROOT/"benchmarks/development-overlay/config.json").read_text(encoding="utf-8"))
    if options.smoke:config.update(samples=3,warmup=1,startup_samples=2)
    env={**os.environ,"FLUXR_OVERLAY_WASM_MODULE":str(wasm)}
    command=["node","--expose-gc"]
    if options.profile:command += ["--cpu-prof",f"--cpu-prof-dir={out}","--cpu-prof-name=overlay.cpuprofile","--cpu-prof-interval=1000"]
    command += [str(ROOT/"benchmarks/development-overlay/run.cjs"),"--out",str(out)]
    if options.smoke:command += ["--smoke"]
    started=time.perf_counter();node=subprocess.run(command,cwd=ROOT,env=env,capture_output=True,text=True,encoding="utf-8",timeout=40)
    (out/"node.log").write_text(node.stdout+node.stderr,encoding="utf-8")
    if node.returncode:raise RuntimeError(f"Node benchmark failed ({node.returncode}); see {out/'node.log'}")
    loopback=http_campaign(out,config,options.profile)
    if options.profile:
        python_profile(out)
        profile=json.loads((out/"overlay.cpuprofile").read_text(encoding="utf-8"))
        top=sorted(profile["nodes"],key=lambda row:row.get("hitCount",0),reverse=True)[:20]
        (out/"node-profile-summary.json").write_text(json.dumps({"samples":len(profile.get("samples",[])),"duration_us":profile["endTime"]-profile["startTime"],"sampled_time_us":sum(profile.get("timeDeltas",[])),"top":[{"function":row["callFrame"]["functionName"],"url":row["callFrame"]["url"],"hits":row.get("hitCount",0)} for row in top],"limits":"V8 JS/WASM sample frames; native/system waits and full WASM source attribution are unavailable"},indent=2)+"\n",encoding="utf-8")
    git=lambda *args:subprocess.check_output(["git",*args],cwd=ROOT,text=True,encoding="utf-8").strip()
    output={"format":"fluxr-development-overlay-benchmark-v1","timestamp_utc":time.strftime("%Y-%m-%dT%H:%M:%SZ",time.gmtime()),
            "source_commit":git("rev-parse","HEAD"),"dirty":git("status","--porcelain"),"python":sys.version,"platform":platform.platform(),
            "wasm_module":str(wasm),"wasm_glue_sha256":hashlib.sha256(wasm.read_bytes()).hexdigest(),"config":config,
            "rust_toolchain":(ROOT/"rust-toolchain.toml").read_text(encoding="utf-8"),"cargo_lock_sha256":hashlib.sha256((ROOT/"Cargo.lock").read_bytes()).hexdigest(),
            "profiled":options.profile,"elapsed_seconds":time.perf_counter()-started,"node_command":command,"loopback":loopback,
            "limits":{"node_timeout_seconds":40,"request_timeout_seconds":4,"server_max_handlers":8,"http_campaign_seconds":30,"no_native_build":True},
            "limitations":["Node DOM/timer/transport doubles do not qualify a physical browser, rendering, focus or IME.",
                "Tracemalloc and forced GC results are separated from logical counts; allocator high-water is not a leak assertion.",
                "No latency budgets or Rust-parity claims; native SQL/preparation/activation timings are separate owner evidence."]}
    (out/"results.json").write_text(json.dumps(output,indent=2)+"\n",encoding="utf-8")
    print(json.dumps({"out":str(out),"elapsed_seconds":output["elapsed_seconds"],"node_exit":node.returncode,"http_metrics":len(loopback["metrics"]),"checks":"passed"}))
if __name__=="__main__":main()
