import base64
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import time
import uuid
import zipfile

BASE = "mcr.microsoft.com/windows/servercore@sha256:38d61956eefb7902210f85f77ccb4b5f8a9d31ee31dba75191db0207a3ba2e55"
HOST = "2624e5aecafb8bcba73d463b7288427c1ce8d006ed7ac133c67738ce8fe393c0"
ZIP = "f9d29db8443ed8db30e246eca3d1c4cd7af70ddb12d8f883586011158eb23f0a"
NATIVE = "c87591514f7b3aa58711f9f4b63d76f0e468f51c6b87acb766751341c1cdd9ac"
ROOT = Path(os.environ["RUNNER_TEMP"]) / "fluxr-bench-separation"
ROOT.mkdir()
EVIDENCE = ROOT / "evidence"
EVIDENCE.mkdir()
PACKAGE = ROOT / "package"
PUBLIC = ROOT / "input"
PUBLIC.mkdir()
CANARY = ROOT / "private-controller-only" / "canary.bin"
CANARY.parent.mkdir()
CANARY.write_bytes(secrets.token_bytes(32))
os.environ["FLUXR_PROBE_PARENT_ONLY"] = "fixed-non-secret-control-marker"
(PUBLIC / "fixture.txt").write_text("bounded checked inputs only", encoding="ascii")

def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def write(name, value):
    (EVIDENCE / name).write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")

def run(*args, timeout=90, check=True, merged=False):
    p = subprocess.run(list(args), stdout=subprocess.PIPE, stderr=subprocess.STDOUT if merged else subprocess.PIPE, timeout=timeout)
    if len(p.stdout) + len(p.stderr or b"") > 4_000_000:
        raise ValueError("tool output exceeded limit")
    if check and p.returncode:
        raise RuntimeError(f"{args[0]} {args[1]} exited {p.returncode}: {(p.stderr or p.stdout).decode(errors='replace')[-2400:]}")
    return p.stdout.decode("utf-8", "replace").strip()

def guest(src):
    return base64.b64encode(src.encode("utf-16le")).decode("ascii")

source = Path(os.environ["RUNNER_TEMP"]) / "upstream" / "downloads" / "FluxR-windows-x64-headless.zip"
assert digest(source) == ZIP
PACKAGE.mkdir()
with zipfile.ZipFile(source) as bundle:
    members = bundle.infolist()
    assert len(members) <= 2048 and sum(m.file_size for m in members) <= 512 * 1024**2
    for m in members:
        dest = (PACKAGE / m.filename).resolve()
        assert dest.is_relative_to(PACKAGE) and not Path(m.filename).is_absolute()
    bundle.extractall(PACKAGE)
assert digest(PACKAGE / "runtime" / "fluxr-game-host.exe") == HOST
run("docker", "pull", BASE, timeout=700)
write("controller.json", {"python": sys.version, "docker": run("docker", "version", "--format", "{{.Server.Version}}"), "base":BASE, "package":ZIP, "host":HOST})

src = r"""
$ErrorActionPreference='Stop'
$identity=[Security.Principal.WindowsIdentity]::GetCurrent()
$principal=New-Object Security.Principal.WindowsPrincipal($identity)
$admin=$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
$adapters=@([Net.NetworkInformation.NetworkInterface]::GetAllNetworkInterfaces() | Where-Object { $_.OperationalStatus -eq 'Up' -and $_.NetworkInterfaceType -ne 'Loopback' })
if($admin -or $adapters.Count -or (Test-Path Env:FLUXR_PROBE_PARENT_ONLY) -or (Test-Path Env:GITHUB_TOKEN) -or (Test-Path Env:GH_TOKEN)){throw 'unexpected authority or network'}
if(Test-Path -LiteralPath '__CANARY__'){throw 'private controller file visible'}
if((Get-Content 'C:\input\fixture.txt' -Raw) -ne 'bounded checked inputs only'){throw 'public fixture unreadable'}
$denied=@()
foreach($p in @('C:\package\probe-write.tmp','C:\input\probe-write.tmp')){
    $blocked=$false
    try{[IO.File]::WriteAllText($p,'test')}catch{$blocked=$true}
    if(!$blocked){throw 'read-only mount accepted write'}
    $denied+=$p
}
$cap=& C:\package\runtime\fluxr-game-host.exe --capabilities
if($LASTEXITCODE){throw 'qualified host launch failed'}
$c=$cap|ConvertFrom-Json
if($c.native_identity -ne '__NATIVE__'){throw 'native identity mismatch'}
$s=[IO.Path]::Combine([IO.Path]::GetTempPath(),'fluxr-owned-scratch.txt')
[IO.File]::WriteAllText($s,'scratch')
if([IO.File]::ReadAllText($s) -ne 'scratch'){throw 'guest scratch unavailable'}
$v=@{user=$identity.Name;administrator=$admin;external_interfaces=$adapters.Count;protected_canary_visible=$false;inherited_parent_marker=$false;credential_env_present=$false;denied_writes=$denied;native_identity=$c.native_identity;abi=$c.abi_version;guest_scratch=$true;cpu_view=[Environment]::ProcessorCount}
$v|ConvertTo-Json -Compress
Start-Sleep -Seconds 6
""".replace("__CANARY__", str(CANARY)).replace("__NATIVE__", NATIVE)

def container(mode, script, wall):
    name = "flx028-" + mode + "-" + uuid.uuid4().hex[:12]
    label = "flx028.benchmark.probe=" + name
    parts = ["docker", "create", "--name", name, "--label", label, "--user", "ContainerUser", "--network", "none", "--cpu-count", "2", "--memory", "2g",
             "--mount", f"type=bind,source={PACKAGE},target=C:\\package,readonly",
             "--mount", f"type=bind,source={PUBLIC},target=C:\\input,readonly"]
    cid = run(*parts, BASE, "powershell.exe", "-NoProfile", "-NonInteractive", "-EncodedCommand", guest(script))
    assert len(cid) == 64 and all(c in "0123456789abcdef" for c in cid)
    inspect = json.loads(run("docker","inspect",cid))[0]
    assert inspect["Config"]["Labels"]["flx028.benchmark.probe"] == name
    h = inspect["HostConfig"]
    mounts = [{"dest":m["Destination"],"rw":m["RW"]} for m in inspect["Mounts"]]
    record = {"id":cid,"image_id":inspect["Image"],"user":inspect["Config"]["User"],"memory":h["Memory"],"cpu_count":h["CpuCount"],"network":h["NetworkMode"],"mounts":mounts,"wall_seconds":wall}
    try:
        assert record["memory"]==2*1024**3 and record["cpu_count"]==2 and record["network"]=="none"
        assert record["user"]=="ContainerUser" and len(mounts)==2 and not any(m["rw"] for m in mounts)
        start=time.monotonic()
        run("docker","start",cid,timeout=60)
        expires=time.monotonic()+wall
        if mode=="positive":
            try:
                record["stats"]=run("docker","stats",cid,"--no-stream","--format","{{json .}}",timeout=12,check=False,merged=True)[:4096]
            except subprocess.TimeoutExpired:
                record["stats"]=None
        timed_out=False
        while json.loads(run("docker","inspect",cid))[0]["State"]["Running"]:
            if time.monotonic()>=expires:
                timed_out=True
                run("docker","stop","--time","1",cid,timeout=25)
                break
            time.sleep(.5)
        state=json.loads(run("docker","inspect",cid))[0]["State"]
        record.update(timed_out=timed_out,running=state["Running"],exit_code=state["ExitCode"],wall_elapsed_seconds=time.monotonic()-start)
        raw=run("docker","logs",cid,check=False,merged=True)
        record["output"]=raw[-6000:]
        write(mode+".json",record)
        assert not state["Running"]
        if mode=="positive":
            assert not timed_out and state["ExitCode"]==0 and NATIVE in raw
        else:
            assert timed_out
    finally:
        state=json.loads(run("docker","inspect",cid))[0]
        if state["Config"]["Labels"].get("flx028.benchmark.probe")!=name: raise RuntimeError("foreign container")
        if state["State"]["Running"]: run("docker","stop","--time","1",cid,timeout=25)
        run("docker","rm",cid)
        write(mode+"-cleanup.json",{"id":cid,"removed":True})

container("positive",src,50)
container("deadline","Start-Sleep -Seconds 180",3)
assert digest(PACKAGE / "runtime" / "fluxr-game-host.exe")==HOST
write("completion.json",{"status":"passed","scope":"Fixed checked-game host on isolated, non-admin Windows runner; no arbitrary native replay admission","real_grader_seed_on_runner":False})
