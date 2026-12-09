"""Final four-client acceptance over an issued, relocated Windows game bundle.

Developer-side standard-library driver; installed consumers use the bundled
PowerShell client. Reuses the accepted host, clients and semantic scenarios.
No native compilation, images, captures or alternative gameplay implementation.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import subprocess
import sys
import uuid

from qualify_game_product import ROOT, checked_path, read, sha, source_inventory, write
from game_product.endpoint_run import Run


SCENARIOS = ["bootstrap", "game-win", "sealed-win", "game-lose_restart",
             "sealed-lose_restart", "game-cover_occlusion", "sealed-cover_occlusion",
             "parallel-cas-isolation", "fork-state-dependency-cancel",
             "invalid-source-effects-budget", "migration-rollback", "asset-replacement"]


def fork_and_recover(run):
    e = run.episodes[0]
    world = e.tools("spawn", project="game", seed=7)["world"]
    fork = None
    artifacts = []
    try:
        world, _ = e.advance(world, 1)
        fork = e.authoring("fork", expected=world)["world"]
        original = e.inspect(world)
        e.check("fork-isolated-identity", (fork["session_id"], fork["world_id"])
                != (world["session_id"], world["world_id"]))
        e.check("fork-preserves-logical-state", e.inspect(fork)[2:] == original[2:])
        candidate = e.authoring("prepare_patch", expected=fork, state_revision=fork["state_revision"],
            edits=[dict(receiver=None, name="player_speed", tail="ret 0.21f")])["artifact"]
        artifacts.append(candidate)
        candidate_base = fork
        fork, _ = e.advance(fork, 1)
        rejected = e.authoring("publish", expected=candidate_base, artifact=candidate)
        artifacts.remove(candidate)
        e.check("state-dependent-candidate-rejected", not rejected["accepted"] and bool(rejected["conflict"]), receipt=rejected)
        # A stale code/dependency pin must reject before any candidate executes.
        stale = world
        first = e.authoring("prepare_patch", expected=world,
            edits=[dict(receiver=None, name="player_speed", tail="ret 0.22f")])["artifact"]
        artifacts.append(first)
        accepted = e.authoring("publish", expected=world, artifact=first)
        e.check("shared-proposal-promoted", accepted["accepted"], receipt=accepted)
        artifacts.remove(first)  # publication consumes the artifact
        world = e.observe(world)
        e.request("authoring", dict(op="prepare_patch", expected=stale,
            edits=[dict(receiver=None, name="player_speed", tail="ret 0.23f")]), expected_error="stale")
        e.check("fork-work-cannot-mutate-shared-state", e.inspect(world) == original)
        # No retry of an admitted mutation: cancel its exact ticket, settle the
        # committed prefix and then release it, even if completion won the race.
        ticket = e.tools("step", expected=fork, ticks=128)["ticket"]
        cancellation = e.tools("cancel", ticket=ticket)
        terminal = e.settle(ticket)
        fork = terminal["world"]
        e.check("cancel-has-bounded-terminal-prefix", terminal["status"] in {"completed", "cancelled"}
                and 0 <= terminal["completed_ticks"] <= 128, cancellation=cancellation, terminal=terminal)
        world, result = e.advance(world, 2)
        e.check("accepted-world-remains-live-after-rejections", result["status"] == "completed")
        return dict(shared_world=world, fork_world=fork, state_conflict=rejected,
                    cancellation=cancellation, terminal=terminal)
    finally:
        for artifact in artifacts:
            e.authoring("release", artifact=artifact)
        for current in (fork, world):
            if current is not None:
                e.tools("destroy", expected=e.observe(current))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bundle", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    bundle = checked_path(args.bundle)
    output = args.output.resolve()
    if output == ROOT or ROOT in output.parents or output == bundle or bundle in output.parents:
        raise ValueError("evidence must be outside source checkout and installation")
    output.mkdir()
    report = dict(schema="fluxr-integrated-game-v1", status="failed", run_id=uuid.uuid4().hex,
                  source_commit=subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT).decode().strip(),
                  bundle=str(bundle), manifest_sha256=sha(bundle / "distribution.json"), outcomes=[])
    run = None
    try:
        source = source_inventory()
        source["tools/verify_integrated_game.py"] = sha(Path(__file__))
        write(output / "source-inventory.json", source)
        report["source_inventory_sha256"] = sha(output / "source-inventory.json")
        tool = checked_path(bundle / "fluxr-game-pack.exe")
        host = checked_path(bundle / "runtime/fluxr-game-host.exe")
        report.update(host_sha256=sha(host), utility_sha256=sha(tool))
        admission = subprocess.run([str(tool), "validate", str(bundle)], capture_output=True, timeout=60)
        (output / "bundle-validation.log").write_bytes(admission.stdout + admission.stderr)
        if admission.returncode:
            raise ValueError("issued bundle validation failed")
        run = Run(host, report["host_sha256"], output, report["run_id"], game=bundle / "game")
        for name in SCENARIOS:
            if name == "bootstrap": action = run.bootstrap
            elif name.startswith("game-"): action = lambda case=name[5:]: run.gameplay(case)
            elif name.startswith("sealed-"): action = lambda case=name[7:]: run.replay(case)
            else: action = {"parallel-cas-isolation": run.parallel,
                "fork-state-dependency-cancel": lambda: fork_and_recover(run),
                "invalid-source-effects-budget": run.invalid,
                "migration-rollback": run.migration, "asset-replacement": run.assets}[name]
            run.scenario(name, action)
            report["outcomes"].append(dict(scenario=name, evidence=name+".json", sha256=sha(output / (name+".json"))))
        closing, run = run, None
        closing.close()
        finish = read(output / "endpoint-result.json")
        if finish["clients"] != 4 or finish["process"]["sha256_after"] != report["host_sha256"]:
            raise ValueError("final host/client identity mismatch")
        current = source_inventory()
        current["tools/verify_integrated_game.py"] = sha(Path(__file__))
        if current != source or sha(bundle / "distribution.json") != report["manifest_sha256"]:
            raise ValueError("integration source or installation changed during execution")
        # All entries are explicitly semantic traces/JSON, never image captures.
        support = ["endpoint-result.json", "eof-shutdown.json", "source-inventory.json",
                   "host-process/start.json", "host-process/finish.json", "host-process/job-events.jsonl"]
        support += [f"fixture_{i}.jsonl" for i in range(4)]
        support += [f"game-{case}-trace.json" for case in ("win", "lose_restart", "cover_occlusion")]
        report["supporting_evidence"] = {name: sha(output / name) for name in support}
        report.update(status="passed", completion=dict(terminal=True, scenarios=len(SCENARIOS)), endpoint=finish)
    except Exception as error:
        report["error"] = dict(type=type(error).__name__, message=str(error))
        raise
    finally:
        try:
            if run is not None:
                run.close()
        finally:
            write(output / "integration.json", report)
    print(json.dumps(dict(status=report["status"], scenarios=len(SCENARIOS), record=str(output / "integration.json"))))


if __name__ == "__main__":
    main()
