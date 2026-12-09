"""Bounded checked-only benchmark control. Never executes candidate commands.

The trusted controller and grader run OUTSIDE the disposable guest. Only the
issued package and a public, fixed host configuration are mounted read-only.
Candidate JSON supplies checked declaration bodies, never paths or commands.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import queue
import subprocess
import threading
import time
import tomllib

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "benchmarks/game-agent-v1.toml"
MAX_BYTES = 32768
KEY = "00" * 32  # Public guest-only capability, NOT an inherited secret.
ALLOWED = {"A": {"camera", "enemy_attack", "heal_amount", "player_speed"},
           "B": {"cooldown", "player_speed"}}


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def save(path, value):
    with Path(path).open("x", encoding="utf-8") as stream:
        json.dump(value, stream, indent=2, allow_nan=False)
        stream.write("\n")


def read(path, limit=MAX_BYTES):
    with Path(path).open("rb") as stream:
        body = stream.read(limit + 1)
    if len(body) > limit:
        raise ValueError("input byte bound")
    return json.loads(body)


def validate_candidate(value, trial, role):
    if set(value) != {"trial", "role", "edits", "asset"} or value["trial"] != trial or value["role"] != role:
        raise ValueError("candidate identity/fields")
    edits = value["edits"]
    if not isinstance(edits, list) or len(edits) != len(ALLOWED[role]):
        raise ValueError("complete role required")
    names = []
    for edit in edits:
        if set(edit) != {"name", "tail"} or edit["name"] not in ALLOWED[role]:
            raise ValueError("non-allowlisted declaration")
        if not isinstance(edit["tail"], str) or not 1 <= len(edit["tail"].encode()) <= 8192:
            raise ValueError("bounded checked body required")
        names.append(edit["name"])
    if set(names) != ALLOWED[role] or len(names) != len(set(names)):
        raise ValueError("duplicate or missing declaration")
    expected_asset = None if role == "A" else {"asset_id": 7, "path": "cue-6.wav"}
    if value["asset"] != expected_asset:
        raise ValueError("asset selection must be fixed-root shipped audio")
    if len(canonical(value)) > MAX_BYTES:
        raise ValueError("candidate byte bound")
    return value


def seal(output):
    """Seal all public contracts. Caller must retain private evaluator commitment."""
    output = Path(output)
    output.mkdir()
    files = [MANIFEST, ROOT / "benchmarks/game-agent-v1/evaluator-contract.md",
             ROOT / "benchmarks/game-agent-v1/participant-prompt.md",
             ROOT / "tools/bench_game_agents.py", ROOT / "tools/game_agent_report.py"]
    manifest = tomllib.loads(MANIFEST.read_text(encoding="utf-8"))
    order_bit = int(manifest["evaluator_seed_commitment"][-1], 16) & 1
    if order_bit != 1 or [t["id"] for t in manifest["trials"]] != ["T1", "T2", "T3", "T4"]:
        raise ValueError("preregistered order mismatch")
    result = dict(schema="fluxr-game-agent-seal-v1", sealed_utc=time.time_ns(),
                  files={str(p.relative_to(ROOT)).replace("\\", "/"): digest(p) for p in files},
                  trials=manifest["trials"], evaluator_seed_commitment=manifest["evaluator_seed_commitment"])
    result["seal_sha256"] = hashlib.sha256(canonical(result)).hexdigest()
    save(output / "seal.json", result)
    return result


def verify_seal(sealed):
    expected = sealed["seal_sha256"]
    body = {k: v for k, v in sealed.items() if k != "seal_sha256"}
    if hashlib.sha256(canonical(body)).hexdigest() != expected:
        raise ValueError("altered seal")
    for name, sha in sealed["files"].items():
        if digest(ROOT / name) != sha:
            raise ValueError("altered workload identity: " + name)


class DockerHost:
    """Exact packaged host with bounded stdio, OS resource caps and wall limit.

    Docker control is trusted. The candidate cannot choose an image, entrypoint,
    mount, environment, operation, shell, native code, or evaluator path.
    """
    def __init__(self, bundle, control, output, manifest):
        self.output = Path(output)
        self.output.mkdir()
        provision_utc = time.time_ns()
        self.started = time.monotonic()
        self.seq = 0
        self.rows = 0
        self.bytes = 0
        self.responses = queue.Queue(8)
        self.log = (self.output / "requests.jsonl").open("x", encoding="utf-8")
        bundle, control = Path(bundle).resolve(strict=True), Path(control).resolve(strict=True)
        self.name = "fluxr-028-" + os.urandom(8).hex()
        args = ["docker", "create", "--name", self.name, "--interactive", "--network", "none",
                "--user", "ContainerUser", "--memory", str(manifest["memory_bytes"]), "--cpu-count", "2",
                "--mount", f"type=bind,source={bundle},target=C:\\bundle,readonly",
                "--mount", f"type=bind,source={control},target=C:\\control,readonly",
                "--entrypoint", "C:\\bundle\\runtime\\fluxr-game-host.exe", manifest["image"],
                "--authoring", "C:\\control\\host.json"]
        self.command(args)
        inspect = json.loads(self.command(["docker", "inspect", self.name]))[0]
        h = inspect["HostConfig"]
        if (h["NetworkMode"] != "none" or h["Memory"] != 2147483648 or
                h["CpuCount"] != 2 or inspect["Config"]["User"] != "ContainerUser" or
                len(inspect["Mounts"]) != 2 or any(m["RW"] for m in inspect["Mounts"])):
            raise ValueError("container separation/configuration mismatch")
        save(self.output / "container-inspect.json", inspect)
        self.stderr = (self.output / "stderr.log").open("xb")
        self.process = subprocess.Popen(["docker", "start", "--attach", "--interactive", self.name],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.stderr)
        self.started = time.monotonic()
        save(self.output / "controller-start.json", dict(provision_started_utc_ns=provision_utc,
             attach_started_utc_ns=time.time_ns(), controller_pid=os.getpid(), attach_pid=self.process.pid,
             command=args, host_sha256=manifest["host_sha256"], process_limit="no candidate process-launch operation; observe docker top",
             io_limits=dict(request_bytes=262144, reply_bytes=262144, aggregate_reply_bytes=33554432, requests=2048)))
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()
        self.timer = threading.Timer(manifest["execution_seconds"], self.kill)
        self.timer.daemon = True
        self.timer.start()
        self.samples = []
        self.stopping = threading.Event()
        self.monitor = threading.Thread(target=self._monitor, daemon=True)
        self.monitor.start()

    def _monitor(self):
        while not self.stopping.is_set() and len(self.samples) < 90:
            try:
                stats = self.command(["docker", "stats", "--no-stream", "--format", "{{json .}}", self.name])
                top = self.command(["docker", "top", self.name])
                self.samples.append(dict(utc_ns=time.time_ns(), stats=stats, processes=top))
            except Exception as error:
                self.samples.append(dict(utc_ns=time.time_ns(), monitor_error=type(error).__name__))
            self.stopping.wait(2)

    @staticmethod
    def command(args):
        result = subprocess.run(args, capture_output=True, timeout=60, check=False)
        if result.returncode or len(result.stdout) > 4 * 1024 * 1024:
            raise RuntimeError("trusted Docker command failed: " + result.stderr[:2048].decode(errors="replace"))
        return result.stdout.decode("utf-8-sig")

    def _read(self):
        try:
            while True:
                raw = self.process.stdout.readline(262145)
                if not raw:
                    self.responses.put(None, timeout=1)
                    return
                self.bytes += len(raw)
                if len(raw) > 262144 or self.bytes > 32 * 1024 * 1024:
                    raise ValueError("output byte bound")
                self.responses.put(json.loads(raw), timeout=1)
        except Exception:
            self.kill()
            try:
                self.responses.put_nowait(None)
            except queue.Full:
                pass

    def request(self, route, op=None, *, reject=False):
        if self.rows >= 2048 or time.monotonic() - self.started > 180:
            raise TimeoutError("run operation/wall bound")
        self.seq += 1
        self.rows += 1
        identity = "bench_" + str(self.seq)
        action = dict(kind=route)
        if route == "tools":
            action["request"] = dict(protocol="fluxr-game-agent-tools-v1", request_id=identity, operation=op)
        elif route == "author":
            action["operation"] = op
        wire = canonical(dict(protocol="fluxr-game-authoring-v1", request_id=identity,
                              author="owner", credential_hex=KEY, action=action)) + b"\n"
        if len(wire) > 262144:
            raise ValueError("request byte bound")
        start = time.monotonic_ns()
        start_utc = time.time_ns()
        self.process.stdin.write(wire)
        self.process.stdin.flush()
        try:
            response = self.responses.get(timeout=30)
        except queue.Empty as error:
            self.kill()
            raise TimeoutError("host response deadline") from error
        self.log.write(json.dumps(dict(started_utc_ns=start_utc, utc_ns=time.time_ns(), elapsed_ns=time.monotonic_ns()-start,
                                       route=route, operation=op, response=response)) + "\n")
        self.log.flush()
        if response is None or response["request_id"] != identity:
            raise ValueError("host exit/stale response")
        if not reject and response["outcome"] != "ok":
            raise ValueError("host rejected operation: " + str(response["error"]))
        return response if reject else response["result"]

    def kill(self):
        subprocess.run(["docker", "kill", self.name], capture_output=True, timeout=15, check=False)

    def close(self):
        self.timer.cancel()
        self.stopping.set()
        try:
            self.process.stdin.close()
            self.process.wait(timeout=15)
        except (OSError, subprocess.TimeoutExpired):
            self.kill()
        save(self.output / "container-finish.json", json.loads(self.command(["docker", "inspect", self.name]))[0])
        self.monitor.join(timeout=60)
        save(self.output / "resource-samples.json", self.samples)
        self.log.close()
        self.stderr.close()
        # Retain stopped container for independent inspection; caller owns retirement.


class Session:
    def __init__(self, host):
        self.host = host
        self.world = None
        self.telemetry_cursor = 0

    def tools(self, op, **args):
        return self.host.request("tools", dict(op=op, **args))

    def author(self, op, **args):
        return self.host.request("author", dict(op=op, **args))

    def observe(self):
        self.world = self.tools("observe", world=self.world)["world"]
        return self.world

    def inspect(self, kind):
        items, offset = [], 0
        for _ in range(16):
            page = self.tools("inspect", expected=self.world,
                              query=dict(kind=kind, path=[], offset=offset, limit=64))
            if page["world"] != self.world:
                raise ValueError("stale observation")
            items.extend(page["items"])
            if not page["truncated"]:
                return items
            next_offset = int(page["next_offset"])
            if not offset < next_offset <= 1048576:
                raise ValueError("nonadvancing inspection")
            offset = next_offset
        raise ValueError("inspection page bound")

    def step(self, ticks, input_value=None):
        if not isinstance(ticks, int) or not 1 <= ticks <= 128:
            raise ValueError("tick bound")
        if input_value is not None:
            self.world = self.tools("input", expected=self.world,
                tick=str(int(self.world["tick"])+1), input=input_value)["world"]
        ticket = self.tools("step", expected=self.world, ticks=ticks)["ticket"]
        deadline = min(self.host.started + 180, time.monotonic() + 30)
        while time.monotonic() < deadline:
            result = self.tools("poll", ticket=ticket)
            if result["status"] in {"completed", "failed", "cancelled", "latediscarded"}:
                self.tools("release", ticket=ticket)
                self.world = result["world"]
                if result["status"] != "completed" or result["fault"] is not None or result["completed_ticks"] != ticks:
                    raise ValueError("failed/partial checked execution")
                return result
            time.sleep(min(.01, max(0, deadline - time.monotonic())))
        raise TimeoutError("task settlement deadline")

    def patch(self, edits, base=None):
        return self.author("prepare_patch", expected=base or self.world,
            edits=[dict(receiver=None, **e) for e in edits], state_revision=None)["artifact"]

    def telemetry(self):
        pages = []
        for _ in range(64):
            page = self.tools("inspect", expected=self.world,
                query=dict(kind="logs", path=[], offset=self.telemetry_cursor, limit=4))
            if page["world"] != self.world:
                raise ValueError("stale telemetry")
            payload = page["telemetry"]
            pages.append(payload)
            next_cursor = int(payload["next_cursor"])
            if not self.telemetry_cursor <= next_cursor <= 18446744073709551615 or (payload["events"] and next_cursor == self.telemetry_cursor):
                raise ValueError("invalid/nonadvancing telemetry cursor")
            self.telemetry_cursor = next_cursor
            if len(payload["events"]) < 4:
                return pages
        raise ValueError("telemetry page bound")

    def publish(self, artifact, base=None):
        result = self.author("publish", expected=base or self.world, artifact=artifact)
        self.observe()
        return result


def execute(session, candidates, cache):
    """Identical barriers for single/two-author submissions; no native build."""
    connection = session.host.request("connect")
    session.world = session.tools("spawn", project="game", seed=7)["world"]
    if cache == "warm":
        session.step(8)
        session.tools("destroy", expected=session.world)
        session.world = session.tools("spawn", project="game", seed=7)["world"]
    session.step(1)
    # Preregistered bug injection is trusted setup, excluded from authoring time.
    injected = session.patch([dict(name="heal_amount", tail="ret -4")])
    if not session.publish(injected)["accepted"]:
        raise ValueError("setup injection failed")
    base = dict(session.world)
    state_before = session.inspect("state")
    prepared = [session.patch(c["edits"], base) for c in candidates]
    first = session.publish(prepared[0], base)
    second = session.publish(prepared[1], base)
    if not first["accepted"] or second["accepted"] or not second["conflict"]:
        raise ValueError("required conflict absent")
    rebased = session.patch(candidates[1]["edits"])
    if not session.publish(rebased)["accepted"]:
        raise ValueError("rebase failed")
    state_after = session.inspect("state")
    if state_before != state_after:
        raise ValueError("stateful reload reset logical state")
    asset = session.author("asset", expected=session.world, operation=dict(op="request", asset_id=7,
        source=dict(path="cue-6.wav", format="Audio", semantic=True)))
    ticket = asset["ticket"]
    deadline = min(session.host.started + 180, time.monotonic() + 30)
    while time.monotonic() < deadline:
        status = session.author("asset", expected=session.world, operation=dict(op="observe", ticket=ticket))
        if status["receipt"]["status"] == "Ready":
            break
        if status["receipt"]["status"] in {"Failed", "Cancelled", "Superseded"}:
            raise ValueError("asset preparation failed")
        time.sleep(min(.01, max(0, deadline - time.monotonic())))
    else:
        raise TimeoutError("asset deadline")
    asset_receipt = session.author("asset", expected=session.world, operation=dict(op="publish", ticket=ticket))
    session.observe()
    publication = dict(session.world)
    first_tick = session.step(1)
    return dict(connection=connection, base=base, publication=publication, first_tick=first_tick,
                state_before=state_before, state_after=state_after,
                asset_receipt=asset_receipt, asset_prepared=status, conflict=second,
                scene=session.inspect("scene"), metrics=session.inspect("metrics"),
                provenance=session.inspect("provenance"), telemetry=session.telemetry(), world=session.world)


def immutable_submission(source, destination, trial, role):
    with Path(source).open("rb") as stream:
        body = stream.read(MAX_BYTES + 1)
    with Path(destination).open("xb") as stream:
        stream.write(body)
    receipt = dict(trial=trial, role=role, sha256=hashlib.sha256(body).hexdigest(),
                   submitted_utc_ns=time.time_ns(), bytes=len(body), status="rejected", value=None)
    try:
        if len(body) > MAX_BYTES:
            receipt["truncated_oversize"] = True
            raise ValueError("submission byte bound; retained bounded prefix, not full-file digest")
        receipt["value"] = validate_candidate(json.loads(body), trial, role)
        receipt["status"] = "admitted"
    except (ValueError, KeyError, TypeError) as error:
        receipt["rejection"] = str(error)
    return receipt


def collect(session, plan):
    """Private data-only input plan. No expressions, code, paths or commands."""
    if set(plan) != {"steps"} or not 1 <= len(plan["steps"]) <= 128:
        raise ValueError("private plan fields/count")
    if sum(s["ticks"] for s in plan["steps"]) > 4096:
        raise ValueError("total tick bound")
    samples = []
    for step in plan["steps"]:
        if set(step) != {"ticks", "input"}:
            raise ValueError("private step fields")
        result = session.step(step["ticks"], step["input"])
        samples.append(dict(world=dict(session.world), state=session.inspect("state"),
            scene=session.inspect("scene"), entities=session.inspect("entities"), ticks=result["ticks"],
            telemetry=session.telemetry()))
    return samples


def prepare_control(bundle, output):
    """Provision public configuration; no credential inherited from controller."""
    output = Path(output)
    output.mkdir()
    schema = read(Path(bundle) / "game/state-schema.json")
    save(output / "host.json", dict(authors={"owner": KEY}, projects=dict(game=dict(
        manifest="C:\\bundle\\game\\game.json", checkpoint_schema=schema, conformance_checkpoints=False)),
        capture_root=None))


def verify_bundle(bundle, manifest):
    bundle = Path(bundle).resolve(strict=True)
    distribution = read(bundle / "distribution.json", 262144)
    if (distribution["host_sha256"] != manifest["host_sha256"] or
            distribution["native_identity"] != manifest["native_identity"] or
            distribution["qualification_source"] != manifest["qualification_source"] or
            digest(bundle / "game/game.fluxr") != manifest["game_sha256"]):
        raise ValueError("unqualified host/native identity")
    actual = digest(bundle / "runtime/fluxr-game-host.exe")
    if actual != manifest["host_sha256"]:
        raise ValueError("host binary changed")
    # This verifies shipped data identity, never an image/render test.
    for entry in distribution["files"]:
        path = (bundle / entry["path"]).resolve(strict=True)
        if bundle not in path.parents or path.stat().st_size != entry["bytes"] or digest(path) != entry["sha256"]:
            raise ValueError("package entry changed")
    return dict(host_sha256=actual, native_identity=manifest["native_identity"], distribution_sha256=digest(bundle/"distribution.json"))


def verify_qualification(receipt, manifest):
    expected = dict(schema="fluxr-checked-isolation-v1", qualified=True,
        host_sha256=manifest["host_sha256"], image=manifest["image"], user="ContainerUser",
        memory_bytes=2147483648, cpu_count=2, network="none",
        mounts=["C:\\bundle:ro", "C:\\control:ro"])
    if any(receipt.get(k) != v for k,v in expected.items()):
        raise ValueError("missing/incompatible independent execution qualification")
    required = {"actual_host_protocol", "non_admin", "read_only_mounts", "no_network",
                "canary_absent", "no_checkout_or_grader_mount", "no_inherited_secrets",
                "resource_caps", "bounded_io", "bounded_process_interface", "deadline_enforced"}
    if set(receipt.get("probes", {})) != required or not all(receipt["probes"].values()):
        raise ValueError("incomplete independent qualification probes")
    if not receipt.get("source_commit") or not receipt.get("run_url") or not receipt.get("artifacts"):
        raise ValueError("qualification lacks source-bound retained evidence")


def run(args):
    sealed = read(args.seal)
    verify_seal(sealed)
    manifest = tomllib.loads(MANIFEST.read_text(encoding="utf-8"))
    trial = next(t for t in manifest["trials"] if t["id"] == args.trial)
    output = args.output
    output.mkdir()
    started = time.time_ns()
    record = dict(schema="fluxr-game-agent-execution-v1", trial=args.trial,
                  kind="trusted_reference" if args.reference else "real_submission_execution",
                  seal_sha256=sealed["seal_sha256"], started_utc_ns=started,
                  status="incomplete", exit_code=None, timed_out=False,
                  provider_usage=None, cost=None, native_compile_attempts="not observable; no candidate launch API",
                  source_revision=manifest["source"], trial_settings=trial)
    host = None
    try:
        verify_qualification(read(args.qualification), manifest)
        record["qualification_sha256"] = digest(args.qualification)
        if digest(args.archive) != manifest["package_sha256"]:
            raise ValueError("issued download ZIP changed")
        record["archive_sha256"] = manifest["package_sha256"]
        record["package"] = verify_bundle(args.bundle, manifest)
        receipts = [immutable_submission(p, output/(role+".json"), args.trial, role)
                    for p, role in zip([args.a,args.b], ["A","B"])]
        record["submission_hashes"] = [r["sha256"] for r in receipts]
        record["submission_receipts"] = [{k:v for k,v in r.items() if k != "value"} for r in receipts]
        if any(r["status"] != "admitted" for r in receipts):
            raise ValueError("rejected bounded candidate; see retained submission receipts")
        candidates = [r["value"] for r in receipts]
        prepare_control(args.bundle, output / "public-control")
        host = DockerHost(args.bundle, output / "public-control", output / "guest", manifest)
        session = Session(host)
        record["execution"] = execute(session, candidates, trial["cache"])
        if args.plan:
            record["samples"] = collect(session, read(args.plan, 262144))
        record["last_world"] = session.world
        record["metrics"] = session.inspect("metrics")
        session.tools("destroy", expected=session.world)
        host.request("disconnect")
        record["status"] = "executed_pending_independent_grade"
    except Exception as error:
        record["error"] = dict(type=type(error).__name__, message=str(error)[:4096])
        record["timed_out"] = isinstance(error, TimeoutError)
    finally:
        if host:
            try:
                host.close()
                finish = read(output / "guest/container-finish.json", 4*1024*1024)
                record["exit_code"] = finish["State"]["ExitCode"]
                record["container_state"] = finish["State"]
                if record["exit_code"] != 0:
                    record["status"] = "failed"
            except Exception as error:
                record["shutdown_error"] = type(error).__name__
                record["status"] = "incomplete"
        record["finished_utc_ns"] = time.time_ns()
        save(output / "execution.json", record)
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    p = sub.add_parser("seal")
    p.add_argument("output", type=Path)
    p = sub.add_parser("submit")
    p.add_argument("source", type=Path)
    p.add_argument("destination", type=Path)
    p.add_argument("trial", choices=["T1", "T2", "T3", "T4"])
    p.add_argument("role", choices=["A", "B"])
    p = sub.add_parser("run")
    for name in ["seal", "qualification", "archive", "bundle", "a", "b", "output"]:
        p.add_argument("--"+name, type=Path, required=True)
    p.add_argument("--trial", choices=["T1", "T2", "T3", "T4"], required=True)
    p.add_argument("--plan", type=Path)
    p.add_argument("--reference", action="store_true", help="label trusted oracle; never count as a real agent episode")
    args = parser.parse_args()
    if args.action == "seal":
        print(json.dumps(seal(args.output)))
    elif args.action == "submit":
        receipt = immutable_submission(args.source, args.destination, args.trial, args.role)
        receipt.pop("value")
        save(str(args.destination)+".receipt.json", receipt)
        print(json.dumps(receipt))
        if receipt["status"] != "admitted":
            raise SystemExit(1)
    else:
        result = run(args)
        print(json.dumps(dict(trial=args.trial, status=result["status"], error=result.get("error"))))
        if result["status"] != "executed_pending_independent_grade":
            raise SystemExit(1)


if __name__ == "__main__":
    main()
