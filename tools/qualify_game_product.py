#!/usr/bin/env python3
"""Qualify a prebuilt game product. No Rust compiler is called by this profile.

Builds belong to the separate CI build step. Every run owns a new external
directory; missing results, wrong identities, ignored fixtures and timeouts fail.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import stat
import subprocess
import sys
import uuid

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "tests/game_product/scenarios.json"
FIXTURE_FILES = ("src", "crates/fluxr-entry/src", "crates/fluxr-entry/Cargo.toml",
                 "crates/fluxr-game-host/src", "crates/fluxr-game-host/build.rs",
                 "crates/fluxr-game-host/Cargo.toml", "crates/fluxr-game-host/Cargo.lock",
                 "schemas/game-api-v1.json", "schemas/game-agent-tools-v1.json", "schemas/game-authoring-v1.json",
                 "Cargo.toml", "Cargo.lock", "build.rs", "rust-toolchain.toml")


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def write(path, value):
    with Path(path).open("x", encoding="utf-8") as output:
        json.dump(value, output, indent=2, allow_nan=False)
        output.write("\n")


def read(path):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError(f"duplicate JSON key: {key}")
            result[key] = value
        return result
    return json.loads(Path(path).read_text(encoding="utf-8"), object_pairs_hook=unique)


def checked_path(path):
    """lstat every component BEFORE resolution/open; reject Windows junctions too."""
    path = Path(path).absolute()
    current = Path(path.anchor)
    for part in path.parts[1:]:
        current /= part
        info = os.lstat(current)
        if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
            raise ValueError("linked or reparse evidence path")
    return path.resolve(strict=True)  # all traversed components were checked first


def evidence_path(directory, relative):
    relative = Path(relative)
    if relative.is_absolute() or relative.drive or not relative.parts or any(p in {".", ".."} for p in relative.parts):
        raise ValueError("unsafe evidence path")
    return checked_path(Path(directory) / relative)


def source_inventory():
    paths = subprocess.check_output(["git", "ls-files", "-z", "--", *FIXTURE_FILES,
                                    "tools/game_product", "tools/qualify_game_product.py",
                                    "tests/game_product", "examples/games/arena", "crates/fluxr-game-host/tests",
                                    ".github/workflows/game-product.yml", "docs/game-qualification-v1.md", "schemas/game-product-v1.json",
                                    "crates/fluxr-game-host/examples", "tests/task_control.rs", "tests/task_steps.rs", "tests/structured_diagnostics.rs", "tests/native_runtime_smoke/fixture.rs"], cwd=ROOT).decode().split("\0")
    # Include newly authored qualification files before their first commit.
    paths += [p.relative_to(ROOT).as_posix() for directory in ("tools/game_product", "tests/game_product")
              for p in (ROOT / directory).rglob("*") if p.is_file() and "__pycache__" not in p.parts]
    paths += ["tools/qualify_game_product.py", "tools/verify_checkout.py"]
    paths += [".github/workflows/game-product.yml", "docs/game-qualification-v1.md", "schemas/game-product-v1.json"]
    return {p: sha(ROOT / p) for p in sorted(set(paths)) if p}


def bounded(command, log, *, timeout=600, limit=33554432, env=None):
    """Reuse FLX-007's bounded drain, private temp and process-tree cleanup."""
    from verify_checkout import Check, run_check
    command = tuple(map(str, command))
    result = run_check(Check(Path(log).stem, command, "complete_product_fixture"),
                       ROOT, Path(log), timeout, limit, env_overrides=env)
    terminal = result["terminal"]
    if terminal in {"passed", "failed"} and result["exit_code"] is not None:
        terminal = "exited"
    if not result["termination_observed_complete"] or not result["output_drain_complete"] or result["output_read_error"]:
        terminal = "cleanup_or_output_incomplete"
    return dict(command=list(command), exit_code=result["exit_code"], terminal=terminal,
                elapsed_seconds=result["duration_seconds"], output_bytes=result["output_observed_bytes"],
                log=Path(log).name, log_sha256=sha(log), verifier=result)


def require_process(row, expected=0):
    if row["terminal"] != "exited" or row["exit_code"] != expected:
        raise ValueError(f"command failed: {row}")


def validate_record(record, directory, manifest, *, host=None, expected=None, manifest_sha256=None):
    """Strict downstream gate; never infer completion from an exit or log phrase."""
    directory = checked_path(directory)
    if record.get("schema") != "fluxr-game-product-v1" or record.get("status") != "passed":
        raise ValueError("product did not pass")
    identity = record["identity"]
    for key in ("run_id", "source_commit", "source_inventory_sha256", "host_sha256", "target"):
        if not isinstance(identity.get(key), str) or not identity[key]:
            raise ValueError(f"missing identity {key}")
    if host is not None and sha(checked_path(host)) != identity["host_sha256"]:
        raise ValueError("consumer executable is not the qualified artifact")
    for key in ("game_source_sha256", "sealed_inputs"):
        if key in manifest and identity.get(key) != manifest[key]:
            raise ValueError("record does not bind the sealed game/input identity")
    if manifest.get("schema") in {"fluxr-game-product-scenarios-v1", "fluxr-game-product-current-scenarios-v1"}:
        if manifest_sha256 is not None and identity.get("scenario_manifest_sha256") != manifest_sha256:
            raise ValueError("scenario manifest changed since qualification")
        if not record.get("supporting_evidence"):
            raise ValueError("missing supporting process traces and ledgers")
        if len(record["commands"]) != 1 + 2 * len(manifest["fixtures"] + manifest["task_fixtures"] + list(manifest.get("primitive_fixtures", {}))):
            raise ValueError("missing or duplicated command outcome")
    for key, value in (expected or {}).items():
        actual = record["profile"] if key == "profile" else identity.get(key)
        if actual != value:
            raise ValueError(f"consumer expected a different {key}")
    if sha(evidence_path(directory, "source-inventory.json")) != identity["source_inventory_sha256"]:
        raise ValueError("corrupt source identities")
    if record.get("completion") != dict(run_id=identity["run_id"], scenario_count=len(record["outcomes"]), terminal=True):
        raise ValueError("missing or stale completion")
    if not record["commands"]:
        raise ValueError("missing command results")
    required = manifest["endpoint"] + manifest["fixtures"] + manifest.get("task_fixtures", []) + manifest.get("process_cases", []) + list(manifest.get("primitive_fixtures", {}))
    if record["profile"] == "rendered":
        required += manifest["rendered"]
        if record.get("device_gate") != "executed_non_image_contracts":
            raise ValueError("rendered device gate unexecuted")
    elif record["profile"] != "headless":
        raise ValueError("unknown product profile")
    names = [row["scenario"] for row in record["outcomes"]]
    if len(names) != len(set(names)) or set(names) != set(required):
        raise ValueError("missing, extra or duplicate scenario")
    evidence_names = []
    for row in record["outcomes"]:
        if row.get("status") != "passed" or row.get("run_id") != identity["run_id"]:
            raise ValueError("failed or stale scenario")
        evidence = row.get("evidence", "")
        path = evidence_path(directory, evidence)
        if sha(path) != row["evidence_sha256"]:
            raise ValueError("corrupted evidence")
        value = read(path)
        if any(value.get(key) != row[key] for key in ("scenario", "run_id", "status")):
            raise ValueError("evidence outcome differs from the product record")
        evidence_names.append(evidence)
    if len(evidence_names) != len(set(evidence_names)):
        raise ValueError("duplicated evidence")
    endpoint = read(evidence_path(directory, "endpoint-result.json"))
    if endpoint["run_id"] != identity["run_id"] or endpoint["host_sha256"] != identity["host_sha256"]:
        raise ValueError("endpoint identity mismatch")
    process = endpoint["process"]
    if (process["exit_code"] != 0 or not process["verified_single_process"]
            or process["active_processes"] != 0 or process["total_processes"] != 1
            or not process["digest_unchanged"] or process["guard_failed"]):
        raise ValueError("host restarted, compiled, failed or did not stop")
    starts = endpoint["process_starts"]
    if len(starts) != 1 or starts[0]["pid"] != process["pid"] or starts[0]["creation_filetime"] != process["creation_filetime"]:
        raise ValueError("hidden restart or missing process creation identity")
    if process["sha256_before"] != identity["host_sha256"] or process["sha256_after"] != identity["host_sha256"]:
        raise ValueError("wrong process executable")
    for row in record["outcomes"]:
        if row["scenario"] in manifest["endpoint"] and row["scenario"] != "eof-shutdown":
            value = read(evidence_path(directory, row["evidence"]))
            if (value.get("host_pid") != process["pid"] or value.get("creation_filetime") != process["creation_filetime"]
                    or value.get("host_sha256") != identity["host_sha256"]):
                raise ValueError("scenario ran in a different host")
    for command in record["commands"]:
        require_process(command, command.get("expected_exit", 0))
        path = evidence_path(directory, command["log"])
        if sha(path) != command["log_sha256"]:
            raise ValueError("missing or corrupt command output")
    for evidence, digest in record.get("supporting_evidence", {}).items():
        path = evidence_path(directory, evidence)
        if sha(path) != digest:
            raise ValueError("supporting process trace or ledger corrupted")
    for scenario in manifest.get("process_cases", []):
        value = read(evidence_path(directory, scenario + ".json"))
        if not value["cases"] or any(c["process"]["exit_code"] != c["expected_exit"] or c["expected_exit"] != 1
                                     or c["fault"]["code"] != c["expected_code"] for c in value["cases"]):
            raise ValueError("negative product case falsely succeeded")
    current = manifest.get("schema") == "fluxr-game-product-current-scenarios-v1"
    if current:
        from game_product.current import validate
        validate(record, directory, manifest)
    elif identity.get("qualification_mode", "historical-exact") != "historical-exact":
        raise ValueError("current qualification cannot substitute for historical exact qualification")
    return True


def fixture_contract(log, inventory):
    selected = re.findall(r"^([^\r\n]+): test$", inventory, re.M)
    completed = re.findall(r"^test (\S+) \.\.\. ok$", log, re.M)
    summaries = re.findall(r"test result: ok\. (\d+) passed; 0 failed; (\d+) ignored;", log)
    if (not selected or len(selected) != len(set(selected)) or set(selected) != set(completed)
            or len(completed) != len(selected) or len(summaries) != 1
            or tuple(map(int, summaries[0])) != (len(selected), 0)):
        raise ValueError("fixture missing, ignored, duplicated or falsely successful")
    return selected


def run(args):
    output = checked_path(args.output.absolute().parent) / args.output.name
    if output.is_relative_to(ROOT):
        raise ValueError("qualification evidence must be outside source")
    output.mkdir()  # exclusive: stale evidence is a hard failure
    manifest_path = MANIFEST
    current = getattr(args, "qualification_mode", "historical-exact") == "current-host"
    if current:
        from game_product.current import CURRENT_MANIFEST
        manifest_path = CURRENT_MANIFEST
    manifest = read(manifest_path)
    identity = dict(run_id=uuid.uuid4().hex,
                    source_commit=subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT).decode().strip(),
                    source_inventory_sha256="unavailable", host_sha256=sha(checked_path(args.host)), target=manifest["platform"],
                    scenario_manifest_sha256=sha(manifest_path), game_source_sha256=manifest["game_source_sha256"],
                    sealed_inputs=manifest["sealed_inputs"])
    report = dict(schema="fluxr-game-product-v1", status="failed", profile=args.profile,
                  identity=identity, commands=[], outcomes=[], unexecuted_targets=manifest["unexecuted_targets"],
                  device_gate="unexecuted" if args.profile == "headless" else "required")
    try:
        if platform.system() != "Windows" or platform.machine().lower() not in ("amd64", "x86_64"):
            raise ValueError("only declared Windows x64 profile is qualified; no platform success skips")
        if sha(args.host) != args.host_sha256:
            raise ValueError("supplied host identity mismatch")
        if current:
            from game_product.current import prepare
            prepare(args, output, manifest, identity)
        source = source_inventory()
        write(output / "source-inventory.json", source)
        with (output / "scenario-manifest.json").open("xb") as retained:
            retained.write(manifest_path.read_bytes())
        identity["source_inventory_sha256"] = sha(output / "source-inventory.json")
        if sha(ROOT / "examples/games/arena/game.fluxr") != manifest["game_source_sha256"]:
            raise ValueError("sealed game source mismatch")
        for case, digest in manifest["sealed_inputs"].items():
            if sha(ROOT / f"examples/games/arena/tests/traces/{case}.json") != digest:
                raise ValueError("sealed input identity mismatch")
        write(output / "invocation.json", dict(command=[sys.executable, *sys.argv], identity=identity,
              platform=platform.platform(), python=sys.version, manifest_sha256=sha(manifest_path),
              host=str(args.host.resolve()), native_source_commit=args.native_source_commit))
        # Binding prebuilt fixtures to source is explicit and reviewed. Reuse is
        # allowed only if the entire native/lock graph equals the recorded build.
        changed = subprocess.check_output(["git", "diff", args.native_source_commit, "--", *FIXTURE_FILES], cwd=ROOT)
        if changed:
            raise ValueError("prebuilt fixture native source differs from the declared build commit")
        for commit, paths in [(args.fixture_source_commit or args.native_source_commit,
                              ["crates/fluxr-game-host/tests", "crates/fluxr-game-host/examples"]),
                             (args.task_source_commit or args.native_source_commit,
                              ["tests/task_control.rs", "tests/task_steps.rs", "tests/structured_diagnostics.rs", "tests/native_runtime_smoke/fixture.rs"])]:
            if subprocess.check_output(["git", "diff", commit, "--", *paths], cwd=ROOT):
                raise ValueError("prebuilt fixture test source differs from its declared build commit")
        from game_product.native_run import admission
        evidence = output / "process-admission.json"
        write(evidence, admission(args, output, identity))
        report["outcomes"].append(dict(scenario="process-admission", status="passed", run_id=identity["run_id"], evidence=evidence.name, evidence_sha256=sha(evidence)))
        worker = [sys.executable, "-B", ROOT / "tools/game_product/endpoint_run.py",
                  args.host.resolve(), args.host_sha256, output, identity["run_id"]]
        if current:
            worker += ["--current-host", args.game_root]
        if args.inject_failure == "checkpoint-assertion":
            worker.append("--inject-checkpoint-failure")
        row = bounded(worker, output / "endpoint.log")
        report["commands"].append(row)
        # Exact owned ephemeral credential file; never upload it after a failed
        # bootstrap/timeout. The host consumes config only at startup.
        config = output / "private-config.json"
        if config.is_file():
            config.unlink()
        require_process(row)
        endpoint = read(output / "endpoint-result.json")
        if current:
            identity["runtime_identity"] = read(output / "bootstrap.json")["observations"]["provenance"]["runtime_identity"]
        for name in manifest["endpoint"]:
            path = output / (name + ".json")
            outcome = read(path)
            if outcome["scenario"] != name or outcome["run_id"] != identity["run_id"]:
                raise ValueError("wrong scenario identity")
            report["outcomes"].append(dict(outcome, evidence=path.name, evidence_sha256=sha(path)))
        primitives = manifest.get("primitive_fixtures", {})
        root_fixtures = manifest["task_fixtures"] + list(primitives)
        for name in manifest["fixtures"] + root_fixtures:
            directory = args.task_fixtures if name in root_fixtures else args.fixtures
            spec = primitives.get(name, {})
            candidates = list(directory.glob(spec.get("binary", name) + "-*.exe"))
            if len(candidates) != 1:
                raise ValueError(f"fixture binary missing or ambiguous: {name}")
            binary = checked_path(candidates[0])
            fixture_digest = sha(binary)
            env = dict(FLUXR_GAME_TEST_ROOT=str(output / (name + "-inputs")))
            Path(env["FLUXR_GAME_TEST_ROOT"]).mkdir()
            # Device-only cases and the optional measurement are explicit. The
            # rendered regular entry supplies actual process/closure contracts.
            selected = spec.get("filters", []) + [word for skip in manifest["fixture_exclusions"].get(name, []) + spec.get("skip", []) for word in ("--skip", skip)]
            inventory = bounded([binary, *selected, "--list"], output / (name + "-inventory.log"), env=env)
            report["commands"].append(inventory)
            require_process(inventory)
            row = bounded([binary, *selected, "--test-threads=1"], output / (name + ".log"), env=env)
            report["commands"].append(row)
            require_process(row)
            tests = fixture_contract((output / row["log"]).read_text(), (output / inventory["log"]).read_text())
            if sha(binary) != fixture_digest:
                raise ValueError("fixture executable changed during execution")
            evidence = output / (name + ".json")
            write(evidence, dict(scenario=name, run_id=identity["run_id"], status="passed", executable=str(binary),
                  sha256=fixture_digest, native_source_commit=args.native_source_commit,
                  fixture_source_commit=(args.task_source_commit if name in root_fixtures else args.fixture_source_commit) or args.native_source_commit, tests=tests,
                  inventory=inventory, execution=row))
            report["outcomes"].append(dict(scenario=name, run_id=identity["run_id"], status="passed",
                                          evidence=evidence.name, evidence_sha256=sha(evidence)))
        if args.profile == "rendered":
            if args.target_contract is None:
                raise ValueError("actual target contract executable required")
            from game_product.native_run import qualify
            for name, result in qualify(args, output, identity).items():
                evidence = output / (name + ".json")
                write(evidence, result)
                report["outcomes"].append(dict(scenario=name, status="passed", run_id=identity["run_id"],
                                              evidence=evidence.name, evidence_sha256=sha(evidence)))
            report["device_gate"] = "executed_non_image_contracts"
        if source_inventory() != source or sha(args.host) != identity["host_sha256"]:
            raise ValueError("source or executable changed during qualification")
        # Explicit non-image trace paths only. Never hash captures or raster data.
        support = ["endpoint-result.json", "invocation.json", "scenario-manifest.json", "host-process/start.json", "host-process/finish.json", "host-process/job-events.jsonl"]
        support += [f"fixture_{n}.jsonl" for n in range(4)]
        support += [f"game-{case}-trace.json" for case in ("win", "lose_restart", "cover_occlusion")]
        if current:
            support += ["native-identity.json", "canonical-reference.json", "canonicalizer.py", "historical-game-manifest.json", "game-input-inventory.json",
                        "current-game/game.json", "identity-process/events.log", "identity-process/process/start.json",
                        "identity-process/process/finish.json", "identity-process/process/job-events.jsonl"]
        for case in ("missing-bootstrap", "native-identity", "missing-schema", "budget", "parse-error", "stale-trace"):
            support += [f"admission-{case}/events.log", f"admission-{case}/process/start.json", f"admission-{case}/process/finish.json"]
        if args.profile == "rendered":
            for name in ("regular-process", "checked-trap", "fuel", "target-process"):
                support += [f"{name}/events.log", f"{name}/process/start.json", f"{name}/process/finish.json"]
            for name in manifest["rendered"]:
                if name in {"renderer-smoke", "normal-render", "transparency-render"}:
                    support += [f"{name}/events.log", f"{name}/process/start.json", f"{name}/process/finish.json"]
        report["supporting_evidence"] = {name: sha(output / name) for name in support}
        report["status"] = "passed"
        report["completion"] = dict(run_id=identity["run_id"], scenario_count=len(report["outcomes"]), terminal=True)
        validate_record(report, output, manifest, manifest_sha256=sha(manifest_path))
    except Exception as error:
        report["status"] = "failed"
        report["error"] = dict(kind=type(error).__name__, detail=str(error))
    write(output / "product.json", report)
    print(json.dumps(dict(status=report["status"], evidence=str(output / "product.json"), error=report.get("error"))))
    return 0 if report["status"] == "passed" else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    p = sub.add_parser("run")
    p.add_argument("--host", type=Path, required=True)
    p.add_argument("--host-sha256", required=True)
    p.add_argument("--native-source-commit", required=True)
    p.add_argument("--fixture-source-commit")
    p.add_argument("--task-source-commit")
    p.add_argument("--fixtures", type=Path, required=True)
    p.add_argument("--task-fixtures", type=Path, required=True)
    p.add_argument("--output", type=Path, required=True)
    p.add_argument("--profile", choices=("headless", "rendered"), default="headless")
    p.add_argument("--qualification-mode", choices=("historical-exact", "current-host"),
                   default="historical-exact", help="explicit current binary qualification against the reviewed canonical historical reference")
    p.add_argument("--target-contract", type=Path)
    p.add_argument("--inject-failure", choices=("checkpoint-assertion",),
                   help="diagnostic only: deliberately fail a real game's checkpoint assertion; this run must exit 1")
    p = sub.add_parser("verify")
    p.add_argument("record", type=Path)
    p.add_argument("--host", type=Path, required=True)
    p.add_argument("--expected-source-commit", required=True)
    p.add_argument("--expected-target", required=True)
    p.add_argument("--expected-profile", choices=("headless", "rendered"), required=True)
    p.add_argument("--expected-manifest-sha256", required=True)
    p.add_argument("--scenario-manifest", type=Path, default=MANIFEST,
                   help="exact retained seal; permits verifying an older qualification independently of the current inventory")
    args = parser.parse_args()
    try:
        if args.action == "run":
            return run(args)
        checked_path(args.record)
        sealed_manifest = checked_path(args.scenario_manifest)
        if sha(sealed_manifest) != args.expected_manifest_sha256:
            raise ValueError("consumer scenario manifest differs from expected seal")
        validate_record(read(args.record), args.record.parent, read(sealed_manifest), host=args.host,
                        manifest_sha256=sha(sealed_manifest),
                        expected=dict(source_commit=args.expected_source_commit, target=args.expected_target,
                                      profile=args.expected_profile, scenario_manifest_sha256=args.expected_manifest_sha256))
        print("complete product record verified")
        return 0
    except Exception as error:
        print(f"qualification rejected: {type(error).__name__}: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
