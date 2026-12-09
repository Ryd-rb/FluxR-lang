"""Actual render/input/device execution, bounded non-image contracts only.

A private never-switched Windows desktop isolates owned diagnostic windows.
This does not automate, enumerate, read, capture or manipulate any user UI.
"""
import contextlib
import ctypes
from ctypes import wintypes
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import threading
import time

from qualify_game_product import ROOT, checked_path, read, sha, write
from game_product.frozen_process import FrozenProcess


@contextlib.contextmanager
def desktop():
    api = ctypes.WinDLL("user32", use_last_error=True)
    api.CreateDesktopW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR, ctypes.c_void_p,
                                  wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p]
    api.CreateDesktopW.restype = wintypes.HANDLE
    api.CloseDesktop.argtypes = [wintypes.HANDLE]
    api.CloseDesktop.restype = wintypes.BOOL
    name = f"fluxr_product_{os.getpid()}_{time.time_ns()}"
    handle = api.CreateDesktopW(name, None, None, 0, 0x87, None)
    if not handle:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        yield name
    finally:
        if not api.CloseDesktop(handle):
            raise ctypes.WinError(ctypes.get_last_error())


def frozen(command, directory, digest, *, desktop_name=None, timeout=60, env=None):
    directory.mkdir()
    p = FrozenProcess(command, expected_sha256=digest, evidence=directory / "process",
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, desktop=desktop_name, env=env)
    p.stdin.close()
    overflow, errors = [], []
    def drain():
        total = 0
        try:
            with (directory / "events.log").open("xb") as output:
                while True:
                    data = p.stdout.read(65536)
                    if not data:
                        break
                    output.write(data[:max(0, 33554432-total)])
                    total += len(data)
                    if total > 33554432:
                        overflow.append(True)
                        p.terminate()
        except Exception as error:
            errors.append(type(error).__name__)
            p.terminate()
    thread = threading.Thread(target=drain, daemon=True)
    thread.start()
    deadline = time.monotonic()+timeout
    timed_out = False
    while p.poll() is None:
        if time.monotonic() > deadline:
            timed_out = True
            p.terminate()
            break
        time.sleep(.01)
    thread.join(10)
    code = p.wait(10)
    if timed_out or overflow or errors or thread.is_alive():
        raise RuntimeError("bounded native process did not complete")
    result = read(directory / "process/finish.json")
    if not result["verified_single_process"] or result["active_processes"] != 0:
        raise RuntimeError("native process descendants or unretired work")
    return code, (directory / "events.log").read_text(), result


def admission(args, output, identity):
    """Negative application/bootstrap cases must actually exit unsuccessfully."""
    game = getattr(args, "game_root", ROOT / "examples/games/arena")
    inputs = output / "admission-inputs"
    inputs.mkdir()
    shutil.copytree(game / "assets", inputs / "assets")
    (inputs / "game.fluxr").write_bytes((game / "game.fluxr").read_bytes())
    base = read(game / "game.json")
    config = inputs / "invalid-config.json"
    config.write_text("{}")  # intentionally no secrets or configured identities
    cases = [("missing-bootstrap", ["--authoring", config], "invalid_argument")]
    # Each source/manifest case gets an independent file, never mutates the game.
    for label, change, expected in [("native-identity", dict(native_identity="foreign-native"), "native_identity"),
                                    ("missing-schema", dict(state_schema_id="unversioned"), "limit"),
                                    ("budget", dict(frame_instructions=0), "limit")]:
        path = inputs / (label + ".json")
        write(path, dict(base, **change))
        cases.append((label, [path], expected))
    (inputs / "invalid.fluxr").write_text("fluxr 1\npub broken")
    write(inputs / "invalid-source.json", dict(base, source="invalid.fluxr"))
    # Use the manifest's released source field name (no alternate parser).
    source_key = "source" if "source" in base else "module"
    if source_key != "source":
        raise ValueError("game manifest source seam changed")
    cases.append(("parse-error", [inputs / "invalid-source.json"], "checked"))
    sealed = read(game / "tests/traces/win.json")
    provenance = dict(sealed["provenance"], runtime_identity="stale-runtime")
    write(inputs / "stale-trace.json", dict(schema="fluxr-tick-trace-v1", provenance=provenance, inputs=sealed["inputs"][:4]))
    write(inputs / "game.json", base)
    cases.append(("stale-trace", ["--headless", inputs / "game.json", inputs / "stale-trace.json"], "replay_provenance"))
    results = []
    for label, arguments, expected in cases:
        code, raw, process = frozen([args.host.resolve(), *arguments], output / ("admission-" + label), identity["host_sha256"])
        events = [json.loads(line) for line in raw.splitlines()]
        faults = [e["data"] for e in events if e["event"] == "fault"]
        if (code != 1 or len(faults) != 1 or faults[0]["code"] != expected
                or any(e["event"] in {"session_started", "frame_completed", "tick_completed"} for e in events)):
            raise ValueError(f"negative admission did not fail before execution: {label}")
        results.append(dict(case=label, expected_exit=1, expected_code=expected, process=process, fault=faults[0]))
    return dict(scenario="process-admission", status="passed", run_id=identity["run_id"], cases=results)


def qualify(args, output, identity):
    game = getattr(args, "game_root", ROOT / "examples/games/arena")
    target_contract = checked_path(args.target_contract)
    inputs = output / "native-game"
    inputs.mkdir()
    shutil.copytree(game / "assets", inputs / "assets")
    source = (game / "game.fluxr").read_text()
    old = "fn should_close 1 s record State bool do 0  1\n  ret false"
    if source.count(old) != 1:
        raise ValueError("checked close fixture seam changed")
    bounded = source.replace(old, "fn should_close 1 s record State bool do 0  1\n  ret le 8 field s ticks")
    (inputs / "game.fluxr").write_text(bounded, newline="\n")
    (inputs / "game.json").write_bytes((game / "game.json").read_bytes())
    extra = {}
    with desktop() as name:
        code, raw, process = frozen([args.host.resolve(), inputs / "game.json"], output / "regular-process",
                                    identity["host_sha256"], desktop_name=name)
        events = [json.loads(line) for line in raw.splitlines()]
        frames = [e["data"] for e in events if e["event"] == "frame_completed"]
        if code != 0 or len(frames) != 8 or not all(f["camera"] and f["mesh_draws"] == 1 for f in frames):
            raise ValueError("regular interactive entry failed render contracts")
        cues = [f["cues"] for f in frames if f["cues"]["intents"]]
        if len(cues) != 1 or cues[0]["delivery"] != "played" or len(cues[0]["irreversible_ids"]) != 1:
            raise ValueError("actual device cue was not delivered")
        if events[-1]["event"] != "host_shutdown" or events[-1]["data"]["failed"]:
            raise ValueError("normal interactive closure incomplete")
        # Exercise failures after a real window starts. All use the identical
        # prebuilt executable; every negative must exit 1 and retain first fault.
        negatives = []
        for label, replacement in [("checked-trap", "ret div 1f 0f"), ("fuel", "do 0 2 while true 0 ret 0f")]:
            (inputs / "game.fluxr").write_text(bounded.replace("fn player_speed 0  float ret 0.18f", "fn player_speed 0  float " + replacement), newline="\n")
            exit_code, log, finish = frozen([args.host.resolve(), inputs / "game.json"], output / label,
                                           identity["host_sha256"], desktop_name=name)
            rows = [json.loads(line) for line in log.splitlines()]
            failures = [row for row in rows if row["event"] == "runtime_failure"]
            if exit_code != 1 or len(failures) != 1 or not rows[-1]["data"]["failed"]:
                raise ValueError("runtime failure falsely succeeded")
            if label == "fuel" and failures[0]["data"]["fault"]["message"] != "module instruction budget exhausted":
                raise ValueError("fuel injection did not reach the instruction limit")
            negatives.append(dict(case=label, process=finish, failure=failures[0]))
        (inputs / "game.fluxr").write_text(bounded, newline="\n")
        code, target_log, target_process = frozen([target_contract, output / "target-inputs"],
            output / "target-process", sha(target_contract), desktop_name=name)
        expected = [
            "FLX024_TARGET_CONTRACT_COMPLETE presentations=6 cameras=12 clears=12 overlays=12 state_rng_preserved=true readback=not_executed",
            "FLX024_CAPTURE_LIFECYCLE_COMPLETE actual_target_render=true cancellation_before_readback=true bounded_retirement=true exact_world_preserved=true"]
        if code != 0 or target_log.splitlines() != expected:
            raise ValueError("actual target/depth/cancellation contracts incomplete")
        candidates = list(args.task_fixtures.glob("fluxr-*.exe"))
        if len(candidates) != 1:
            raise ValueError("unambiguous native renderer contract binary required")
        renderer = checked_path(candidates[0])
        checks = [
            ("renderer-smoke", "native_runtime::render_smoke::renders_bounded_scene", "FLUXR_NATIVE_RENDER_COMPLETE frames=3"),
            ("normal-render", "native_runtime::mesh::normal_tests::manual_normal_lighting_reference", "FLX005_RENDER_CONTRACT passed frames=3 draws=60 finite_transforms=true; visual_match=manual_unrecorded"),
            ("transparency-render", "native_runtime::canvas::queue_tests::scene_queue_real_graphics", "FLX006_GRAPHICS_COMPLETE frames=8 permutations=6 non_image_contracts=passed visual_review=not_performed")]
        for label, test, marker in checks:
            code, log, finish = frozen([renderer, "--ignored", "--exact", test, "--nocapture", "--test-threads=1"],
                output / label, sha(renderer), desktop_name=name, env=dict(FLUXR_NORMAL_FRAMES="3"))
            if code != 0 or marker not in log.splitlines() or not re.search(r"test result: ok\. 1 passed; 0 failed; 0 ignored;", log):
                raise ValueError("actual renderer contract did not complete: " + label)
            metadata = dict(re.findall(r"^graphics_(vendor|renderer)=(.+)$", log, re.M))
            if label == "renderer-smoke" and set(metadata) != {"vendor", "renderer"}:
                raise ValueError("selected graphics adapter metadata absent")
            extra[label] = dict(scenario=label, status="passed", run_id=identity["run_id"], process=finish,
                                test=test, completion=marker, adapter=metadata,
                                scope="actual non-image renderer assertions; manual visual match not inferred")
    return {**extra, "regular-entry": dict(scenario="regular-entry", status="passed", run_id=identity["run_id"],
                process=process, frames=len(frames), cues=cues, negative_processes=negatives,
                source_sha256=sha(game / "game.fluxr"), bounded_source_sha256=sha(inputs / "game.fluxr"),
                source_delta="Only should_close becomes ticks >= 8. Failure cases separately labelled.",
                input="actual physical_input polling with semantic mapping fixture; no OS injection or human keyboard claim",
                device="Windows native Macroquad OpenGL path; hardware adapter name unavailable from frozen CLI",
                visual_review="Inherited FLX-027 manual review only when exact binary/source/assets match; no automated image work"),
            "target-contract": dict(scenario="target-contract", status="passed", run_id=identity["run_id"],
                executable=str(args.target_contract.resolve()), sha256=sha(args.target_contract),
                process=target_process, completion_lines=expected, images="not created/read/tested")}
