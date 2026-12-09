"""Focused overlay gates. The checkout verifier owns the outer timeout and source snapshot."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
APP = "crates/fluxr-app-host/Cargo.toml"
GAME = "crates/fluxr-game-host/Cargo.toml"
WIN = "crates/fluxr-win32/Cargo.toml"


def run(argv, *, env=None, capture=False, check=True):
    print("+", subprocess.list2cmdline([str(x) for x in argv]), flush=True)
    result = subprocess.run(argv, cwd=ROOT, env=env, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE if capture else None,
                            stderr=subprocess.STDOUT if capture else None,
                            encoding="utf-8", errors="replace", timeout=850)
    if capture and (check and result.returncode or not check):
        print(result.stdout[-12000:])
    if check:
        result.check_returncode()
    return result


def target():
    value = os.environ.get("CARGO_TARGET_DIR")
    if not value or Path(value).resolve().is_relative_to(ROOT):
        raise ValueError("Set CARGO_TARGET_DIR outside the checkout")
    return Path(value).resolve()


def rust_tests(manifest, args, expected, *, ignored=False):
    cargo = ["cargo", "test", "--locked"]
    if manifest:
        cargo += ["--manifest-path", manifest]
    invocation = [*cargo, *args, "--", "--test-threads=1"]
    if ignored:
        invocation.append("--ignored")
    result = run(invocation, capture=True)
    output = result.stdout
    print(output[-9000:])
    for name in expected:
        if not re.search(r"^test \S*" + re.escape(name) + r"\S* \.\.\. ok$", output, re.M):
            raise ValueError(f"Required Rust test missing: {name}")
    skipped = re.findall(r"^test (\S+) \.\.\. ignored", output, re.M)
    allowed = {"closed_outcome_draw_preserves_control_and_camera", "paused_geometry_matches_resized_native_surface"}
    if any(name.split("::")[-1] not in allowed for name in skipped):
        raise ValueError(f"Unexpected ignored tests: {skipped}")


def hosts():
    target()
    for mod, args, names in [
        (None, ["--features","native-runtime","--lib","dev_overlay::"], ["shared_interaction_transitions","bound_file_delivery"]),
        (None, ["--features","native-runtime","--lib","native_runtime::development::"], ["small_controls_and_held_game_keys","selection_replacement","inspector_can_select"]),
        (None, ["--features","native-runtime","--lib","clipped_bounds"], ["clipped_bounds"]),
        (None, ["--features","native-runtime","--lib","preview_admits_checked_frame"], ["preview_admits_checked_frame"]),
        (None, ["--features","native-runtime","--lib","paused_owner_rejects"], ["paused_owner_rejects"]),
        (None, ["--lib","closing_a_busy_worker"], ["closing_a_busy_worker"]),
        (APP, ["--lib"], ["preview_sql_work_is_cumulative"]),
        (GAME, ["--test","publication"], ["interactive_preview_keeps_tick_and_state"]),
        (GAME, ["--lib","overlay_controls::"], ["overlay_controls::"]),
        (GAME, ["--lib","cancellation_during_capture"], ["cancellation_during_capture"]),
        (GAME, ["--bins","owner_remains_responsive"], ["owner_remains_responsive"]),
    ]:
        rust_tests(mod,args,names)
    if os.name == "nt":
        rust_tests(APP, ["--bins","source_loading_tracks"], ["source_loading_tracks"])
        for name in ["source_control_tests", "presentation_ack_follows", "f10_system_message", "keyed_control_selection"]:
            rust_tests(WIN, ["--lib",name], [name])
    for name in ["paused_geometry_matches","closed_outcome_draw"]:
        rust_tests(None, ["--features","native-runtime","--lib",name], [name], ignored=True)
    rust_tests(GAME, ["--bins","active_overlay_step"], ["active_overlay_step"], ignored=True)


def native_surface(tmp):
    probe=tmp/"probe.rs"
    probe.write_text("extern crate fluxr;\nuse fluxr::dev_overlay::Config;\npub fn probe() { let _ = Config::default(); }\n", encoding="utf-8")
    for profile in ["debug","release"]:
        argv=["cargo","build","--locked","--lib","--message-format=json"]
        if profile=="release":
            argv += ["--release"]
        result=run(argv,capture=True)
        records=[json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
        files=[Path(file) for r in records if r.get("reason")=="compiler-artifact" and r["target"]["name"]=="fluxr"
               for file in r["filenames"] if file.endswith(".rlib")]
        if len(files)!=1:
            raise ValueError("Missing or ambiguous compiled FluxR rlib")
        output=run(["rustc",str(probe),"--crate-type=lib","--emit=metadata","--extern",f"fluxr={files[0]}",
                    "-L",f"dependency={target()/profile/'deps'}","--out-dir",str(tmp)],capture=True,check=False)
        if profile=="debug":
            output.check_returncode()
        elif output.returncode==0 or "E0432" not in output.stdout or "dev_overlay" not in output.stdout:
            raise ValueError("Release import probe did not fail specifically on the excluded module")


def stage_public(tmp):
    staged=tmp/"public"
    staged.mkdir()
    for name in ["index.html","editor.js","playback.js","well.fluxr","well.replay.json"]:
        shutil.copyfile(ROOT/"web"/name,staged/name)
    return staged


def javascript(tmp):
    import urllib.request
    import urllib.error
    staged=stage_public(tmp)
    bindings={}
    for profile in ["debug","release"]:
        argv=["cargo","build","--locked","--lib","--target","wasm32-unknown-unknown"]
        if profile=="release":
            argv.append("--release")
        run(argv)
        artifact=target()/"wasm32-unknown-unknown"/profile/"fluxr.wasm"
        for fmt in ["nodejs","web"]:
            out=tmp/f"{profile}-{fmt}"
            run(["wasm-bindgen","--target",fmt,"--out-dir",str(out),str(artifact)])
            bindings[profile,fmt]=out
        print(profile,"wasm",hashlib.sha256(artifact.read_bytes()).hexdigest())
    run(["node","tools/tests/overlay_exports.cjs",str(bindings["debug","nodejs"]),
         str(bindings["release","nodejs"]),str(staged),str(bindings["debug","web"]),str(bindings["release","web"])])
    shutil.copytree(bindings["debug","web"],staged/"pkg")
    with served(staged,tmp/"reports") as base:
        for path in ["/","/editor.js","/playback.js","/__fluxr/overlay.js","/__fluxr/session-v2.js","/pkg/fluxr.js","/pkg/fluxr_bg.wasm","/well.fluxr","/well.replay.json"]:
            with urllib.request.urlopen(base+path,timeout=5) as response:
                body=response.read()
                if not body or path.endswith(".wasm") and body[:4]!=b"\0asm":
                    raise ValueError("Invalid asset "+path)
        try:
            urllib.request.urlopen(base+"/missing-overlay-module.js",timeout=5)
        except urllib.error.HTTPError as error:
            if error.code!=404:
                raise
        else:
            raise ValueError("Missing module sentinel unexpectedly served")
    files=["web/verify.test.cjs", *[f"tools/tests/overlay_{name}.cjs" for name in
           ("receipts","notes","v2","lifecycle","inspection","inspector","interactions")]]
    # Each file must register at least one test. The shared harness only provides test support.
    inventory={p.name for p in (ROOT/"tools/tests").glob("overlay_*.cjs") if p.name not in {"overlay_harness.cjs","overlay_exports.cjs"}}
    if inventory!={Path(path).name for path in files[1:]}:
        raise ValueError(f"Update overlay suite inventory: {inventory}")
    for path in files:
        env={**os.environ,"FLUXR_OVERLAY_WASM_MODULE":str(bindings["debug","nodejs"]/"fluxr.js")}
        env.pop("FLUXR_OVERLAY_INTERACTION_FIXTURES",None)
        result=run(["node","--test","--test-reporter=tap",path],env=env,capture=True)
        print(result.stdout[-450:])
        if not re.search(r"^# pass [1-9]\d*$",result.stdout,re.M) or not all(
                f"# {key} 0" in result.stdout.splitlines() for key in ["cancelled","skipped","todo","fail"]):
            raise ValueError("Incomplete suite: "+path)
    output=run([sys.executable,"-B","-m","tools.run_python_suite","tools/tests","test_overlay_web.py"],capture=True).stdout
    print(output[-3000:])
    if not re.search(r"^Ran [1-9]\d* tests?",output,re.M) or "skipped" in output:
        raise ValueError("Incomplete loopback server suite")


@contextmanager
def served(public, reports):
    from tools.overlay_web import OverlayServer
    import threading
    reports.mkdir(exist_ok=True)
    server=OverlayServer(public,reports,{},0,True)
    thread=threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}"
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


def browser(tmp):
    executable=os.environ.get("FLUXR_OVERLAY_BROWSER")
    if not executable or not Path(executable).is_file():
        raise ValueError("INCOMPLETE: set FLUXR_OVERLAY_BROWSER to an installed Chromium/Edge executable")
    run(["cargo","build","--locked","--lib","--target","wasm32-unknown-unknown"])
    public=stage_public(tmp)
    run(["wasm-bindgen","--target","web","--out-dir",str(public/"pkg"),
         str(target()/"wasm32-unknown-unknown"/"debug"/"fluxr.wasm")])
    with served(public,tmp/"reports") as base:
        result=run(["node","tools/overlay_browser.cjs",base],capture=True)
        print(result.stdout)
        observed=json.loads(result.stdout.splitlines()[-1])
        session=tmp/"reports"/observed["session"]
        from tools.overlay_protocol import decode,validate
        for name,kind in [("report-1.json","report"),("receipt-1.json","receipt"),("receipt-2.json","receipt"),("receipt-3.json","receipt")]:
            raw=(session/name).read_bytes()
            value=decode(raw)
            validate(value,kind)
            if value["session"]!=observed["session"] or value["report"]!=observed["report"]:
                raise ValueError("Browser evidence belongs to a different report")
            print("bridge-artifact",name,hashlib.sha256(raw).hexdigest(),
                  value.get("phase","report"),value.get("code"))


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gate",choices=("hosts","artifacts","browser"))
    mode=parser.parse_args().gate
    print(platform.platform(),flush=True)
    if mode=="hosts":
        hosts()
    else:
        target()
        with tempfile.TemporaryDirectory(prefix="fluxr-overlay-") as directory:
            tmp=Path(directory)
            if tmp.resolve().is_relative_to(ROOT):
                raise ValueError("Set a temporary directory outside the checkout")
            if mode=="artifacts":
                native_surface(tmp)
                javascript(tmp)
            else:
                browser(tmp)
    print("FLUXR_OVERLAY_GATE_COMPLETE",mode)


if __name__=="__main__":
    main()
