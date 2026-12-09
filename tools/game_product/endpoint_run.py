"""One guarded frozen host, original Relay Yard endpoint and complete scenarios."""
from __future__ import annotations

import concurrent.futures
import copy
import json
from pathlib import Path
import secrets
import struct
import sys
import threading
import time
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "examples/games/arena/tests"))
from qualify_game_product import read, sha, write
from game_product.frozen_process import FrozenProcess
from endpoint import Episode, decode, load_client, snapshot
from scenarios import Game


class BoundedLedger:
    def __init__(self, stream):
        self.stream, self.count = stream, stream.tell()

    def write(self, text):
        self.count += len(text.encode("utf-8"))
        if self.count > 33554432:
            raise ValueError("episode ledger exceeded existing 32 MiB output bound")
        return self.stream.write(text)

    def flush(self):
        self.stream.flush()

    def close(self):
        self.stream.close()


class Run:
    def __init__(self, binary, digest, output, run_id, *, game=None, current=False):
        self.output, self.run_id = output, run_id
        self.game = Path(game) if game is not None else ROOT / "examples/games/arena"
        self.current = current
        self.client = load_client(ROOT / "crates/fluxr-game-host/examples/authoring/client.py")
        credentials = {f"fixture_{n}": secrets.token_urlsafe(32) for n in range(4)}
        self.config = output / "private-config.json"
        self.config.write_text(json.dumps(dict(authors={k: v.encode().hex() for k,v in credentials.items()},
            projects=dict(game=dict(manifest=str(self.game / "game.json"),
                checkpoint_schema=read(self.game / "state-schema.json"), conformance_checkpoints=False)),
            capture_root=None)))
        self.starts = []
        def factory(command, **kwargs):
            process = FrozenProcess(command, expected_sha256=digest, evidence=output / "host-process", **kwargs)
            self.starts.append(read(output / "host-process/start.json"))
            return process
        with patch.object(self.client.subprocess, "Popen", factory):
            self.host = self.client.HostMux(binary, self.config)
        self.broker = self.client.LocalBroker(("127.0.0.1", 0), self.host)
        self.thread = threading.Thread(target=lambda: self.broker.serve_forever(poll_interval=.01), daemon=True)
        self.thread.start()
        self.authors, self.episodes = [], []
        for name, secret in credentials.items():
            author = self.client.Author(self.broker.server_address[1], name, secret)
            self.authors.append(author)
            self.episodes.append(Episode(author, output / (name + ".jsonl"), "FLX-025 deterministic fixture client"))
            self.episodes[-1].output = BoundedLedger(self.episodes[-1].output)
        self.digest = digest

    def scenario(self, name, function):
        before = self.host.process.poll()
        if before is not None:
            raise RuntimeError("host exited before scenario")
        result = function()
        if self.host.process.pid != self.starts[0]["pid"] or self.host.process.poll() is not None:
            raise RuntimeError("host process did not survive scenario")
        write(self.output / (name + ".json"), dict(scenario=name, run_id=self.run_id, status="passed",
              host_pid=self.host.process.pid, creation_filetime=self.starts[0]["creation_filetime"],
              host_sha256=self.digest, observations=result))

    def bootstrap(self):
        e = self.episodes[0]
        capabilities = e.authoring("capabilities")
        world = e.tools("spawn", project="game", seed=7)["world"]
        try:
            provenance = e.inspect(world, "provenance")[0]
            sealed = read(self.game / "tests/traces/win.json")["provenance"]
            if self.current:
                from game_product.canonical import same_semantic_provenance
                same_semantic_provenance(provenance, sealed)
                e.check("actual-current-native-identity", provenance["native_identity"] == read(self.game / "game.json")["native_identity"])
            else:
                e.check("exact-native-game-build-identities", provenance == sealed, actual=provenance)
            e.check("four-distinct-authenticated-clients", len({a.client_id for a in self.authors}) == 4)
            return dict(provenance=provenance, capabilities=capabilities, clients=[a.client_id for a in self.authors])
        finally:
            e.tools("destroy", expected=world)

    def gameplay(self, case):
        game = Game(self.episodes[0])
        try:
            getattr(game, case)()
            game.save(self.output / ("game-" + case + "-trace.json"))
            return dict(ticks=len(game.ticks), final_world=game.world, final_state=game.state())
        finally:
            game.close()

    def injected_checkpoint_failure(self):
        game = Game(self.episodes[0])
        try:
            game.enter_combat()  # actual meaningful game checkpoint first
            result = self.episodes[0].tools("assert", expected=game.world,
                checks=[dict(path=[2], equals=dict(i64=-999))])
            self.episodes[0].check("deliberately-false-checkpoint-assertion", result["passed"], result=result)
            raise AssertionError("negative assertion was incorrectly reported as passed")
        finally:
            game.close()

    def replay(self, case):
        if self.current:
            return self.current_replay(case)
        e = self.episodes[0]
        record = read(self.game / ("tests/traces/" + case + ".json"))
        w = e.tools("spawn", project="game", seed=record["provenance"]["seed"])["world"]
        try:
            e.check("sealed-exact-provenance", e.inspect(w, "provenance")[0] == record["provenance"])
            hashes, offset = [], 0
            while offset < len(record["inputs"]):
                value = record["inputs"][offset]
                channels = dict(zip(["x", "z", "turn", "action"],
                    [struct.unpack("<f", struct.pack("<I", bits))[0] for bits in value["axes"]]))
                e.check("no-silent-input-projection", snapshot(**channels) == value)
                count = 1
                while count < 128 and offset+count < len(record["inputs"]) and record["inputs"][offset+count] == value:
                    count += 1
                w, result = e.advance(w, count, **channels)
                hashes.extend(row["semantic_hash"] for row in result["ticks"])
                offset += count
            state = [decode(v) for v in e.inspect(w)]
            e.check("every-sealed-tick", hashes == record["semantic_hashes"])
            e.check("independent-final-outcome", state[2:] == record["expected_state_tail"])
            return dict(ticks=len(hashes), semantic_hashes=hashes, final_state_tail=state[2:], world=w,
                        input_record_sha256=sha(self.game / ("tests/traces/" + case + ".json")))
        finally:
            e.tools("destroy", expected=w)

    def current_replay(self, case):
        from game_product.canonical import capture, same_semantic_provenance
        reference = read(self.output / "canonical-reference.json")["cases"][case]
        record = read(self.game / ("tests/traces/" + case + ".json"))
        e = self.episodes[0]
        world = e.tools("spawn", project="game", seed=record["provenance"]["seed"])["world"]
        actual = []
        hashes = []
        try:
            provenance = e.inspect(world, "provenance")[0]
            same_semantic_provenance(provenance, record["provenance"])
            for index, value in enumerate(record["inputs"]):
                axes = [struct.unpack("<f", struct.pack("<I", bits))[0] for bits in value["axes"]]
                channels = dict(zip(["x", "z", "turn", "action"], axes))
                e.check("no-silent-current-input-projection", snapshot(**channels) == value)
                world, receipt = e.advance(world, 1, **channels)
                if len(receipt["ticks"]) != 1:
                    raise ValueError("current observation did not cover exactly one tick")
                tick = receipt["ticks"][0]
                observed = capture(e, world, tick, value, provenance["state_entities"])
                e.check("current-canonical-outcome-and-commands", observed == reference["ticks"][index], tick=index + 1)
                actual.append(observed)
                hashes.append(tick["semantic_hash"])
            state = [decode(value) for value in e.inspect(world)]
            e.check("independent-current-final-outcome", state[2:] == record["expected_state_tail"])
            return dict(qualification_mode="current-host", ticks=len(actual), canonical_ticks=actual,
                        current_semantic_hashes=hashes, current_provenance=provenance,
                        input_record_sha256=sha(self.game / ("tests/traces/" + case + ".json")))
        finally:
            e.tools("destroy", expected=world)

    def parallel(self):
        episodes = self.episodes
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            worlds = list(pool.map(lambda e: e.tools("spawn", project="game", seed=7)["world"], episodes))
        try:
            e, peer = episodes[0], episodes[1]
            before = [e0.inspect(w) for e0, w in zip(episodes, worlds)]
            peer.request("tools", dict(op="observe", world=worlds[0]), expected_error="unauthorized")
            # Simultaneous disjoint world preparations/publications.
            def edit(i):
                ep, w = episodes[i], worlds[i]
                p = ep.authoring("prepare_patch", expected=w, edits=[dict(receiver=None, name="player_speed", tail="ret 0.19f")])
                r = ep.authoring("publish", expected=w, artifact=p["artifact"])
                ep.check("private-edit-accepted", r["accepted"])
                return ep.observe(w)
            with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
                worlds[2:] = list(pool.map(edit, [2,3]))
            e.check("private-edits-isolated", e.inspect(worlds[0]) == before[0] and peer.inspect(worlds[1]) == before[1])
            for i in [1,2]:
                e.tools("grant", expected=worlds[0], grantee=self.authors[i].client_id, mutation=True)
            base = worlds[0]
            def proposal(i):
                ep = episodes[i]
                return ep.authoring("prepare_patch", expected=base,
                    edits=[dict(receiver=None, name="player_speed", tail=f"ret 0.{20+i}f")])["artifact"]
            with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
                proposals = list(pool.map(proposal, [1,2]))
                results = list(pool.map(lambda pair: episodes[pair[0]].authoring("publish", expected=base, artifact=pair[1]), zip([1,2],proposals)))
            e.check("one-atomic-cas-winner", sum(bool(r["accepted"]) for r in results) == 1 and
                    sum(bool(r["conflict"]) for r in results) == 1, results=results)
            worlds[0] = e.observe(base)
            e.check("publication-preserves-state", e.inspect(worlds[0]) == before[0])
            # Author quota is frozen at two worlds, independent of global capacity.
            extra = e.tools("spawn", project="game", seed=8)["world"]
            try:
                rejected = self.authors[0].tools(dict(op="spawn", project="game", seed=9))
                e.record("response", route="tools", response=rejected)
                e.check("world-quota-fails-explicitly", rejected["outcome"] == "error" and rejected["error"]["code"] in {"capacity", "resource_limit"})
            finally:
                e.tools("destroy", expected=extra)
            long = episodes[3].tools("step", expected=worlds[3], ticks=128)["ticket"]
            # Control must remain available while this persistent bounded job is
            # admitted. Exact fairness quanta are checked by the owner fixtures.
            observed = e.observe(worlds[0])
            e.check("short-control-independent", observed == worlds[0])
            result = episodes[3].settle(long)
            worlds[3] = result["world"]
            e.check("long-work-completes", result["status"] == "completed" and result["completed_ticks"] == 128)
            return dict(publications=results, long_task=result, short_control=observed)
        finally:
            for ep, world in zip(episodes, worlds):
                ep.tools("destroy", expected=ep.observe(world))

    def invalid(self):
        e = self.episodes[0]
        w = e.tools("spawn", project="game", seed=7)["world"]
        try:
            w, _ = e.advance(w, 1)
            baseline, state, entities = copy.deepcopy(w), e.inspect(w), e.inspect(w, "entities")
            for tail in ["ret", "ret true", "ret missing_qualification_symbol"]:
                rejected = self.authors[0].authoring(dict(op="prepare_patch", expected=w,
                    edits=[dict(receiver=None, name="player_speed", tail=tail)]))
                e.record("response", route="authoring", response=rejected)
                e.check("invalid-source-rejected", rejected["outcome"] == "error", error=rejected["error"])
                e.check("last-good-source-state", e.observe(w) == baseline and e.inspect(w) == state and e.inspect(w, "entities") == entities)
            checkpoint = e.authoring("checkpoint", expected=w)["artifact"]
            outcomes = []
            try:
                cases = [("player_speed", "ret div 1f 0f"), ("player_speed", "do 0 2 while true 0 ret 0f"),
                         ("scene_draws", (self.game / "game.fluxr").read_text().split("fn scene_draws 1 state record State list enum Draw ", 1)[1].split("\npub game_frame", 1)[0].replace("push draws wrap Draw Mesh new Placement 6 1 ", "push draws wrap Draw Mesh new Placement 6 999 "))]
                for name, tail in cases:
                    patch0 = e.authoring("prepare_patch", expected=w, edits=[dict(receiver=None,name=name,tail=tail)])
                    publication = e.authoring("publish", expected=w, artifact=patch0["artifact"])
                    e.check("faulting-candidate-admitted", publication["accepted"])
                    w = e.observe(w)
                    faultbase, faultstate, faultentities = copy.deepcopy(w), e.inspect(w), e.inspect(w,"entities")
                    job = e.tools("step", expected=w, ticks=2)["ticket"]
                    result = e.settle(job)
                    w = result["world"]
                    e.check("fault-is-terminal-zero-prefix", result["status"] == "failed" and result["fault"] is not None and result["completed_ticks"] == 0, result=result)
                    if "while true" in tail:
                        e.check("instruction-fuel-is-terminal", result["fault"]["message"] == "module instruction budget exhausted")
                    e.check("fault-preserves-last-good", w == faultbase and e.inspect(w) == faultstate and e.inspect(w,"entities") == faultentities)
                    outcomes.append(result)
                    w = e.authoring("rollback", expected=w, artifact=checkpoint)["world"]
            finally:
                e.authoring("release", artifact=checkpoint)
            return dict(terminal_faults=outcomes)
        finally:
            e.tools("destroy", expected=e.observe(w))

    def migration(self):
        e=self.episodes[0]
        w=e.tools("spawn",project="game",seed=7)["world"]
        def observe(): return e.observe(w)
        def state(): return [decode(v) for v in e.inspect(w)]
        def patch(name,tail):
            return e.authoring("prepare_patch",expected=w,edits=[dict(receiver=None,name=name,tail=tail)],state_revision=None)
        w,r=e.advance(w,1)
        before=copy.deepcopy(w); before_state=state();before_entities=e.inspect(w,"entities")
        rejected=self.authors[0].authoring(dict(op="prepare_patch",expected=w,edits=[dict(receiver=None,name="player_speed",tail="ret missing_arena_symbol")],state_revision=None))
        e.record("response",route="authoring",response=rejected)
        e.check("invalid-source-rejected",rejected["outcome"]=="error",error=rejected["error"])
        e.check("source-rejection-preserves-entire-state-pin",observe()==before and state()==before_state and e.inspect(w,"entities")==before_entities)
        one=patch("player_speed","ret 0.21f")
        two=patch("player_speed","ret 0.21f")
        checkpoint=e.authoring("checkpoint",expected=w)["artifact"]
        accepted=e.authoring("publish",expected=w,artifact=one["artifact"])
        e.check("compatible-speed-patch-accepted",accepted["accepted"],receipt=accepted)
        w=observe();preserved=copy.deepcopy(w)
        e.check("code-patch-preserves-player-native-state",state()==before_state and e.inspect(w,"entities")==before_entities)
        conflict=e.authoring("publish",expected=before,artifact=two["artifact"])
        e.check("stale-publication-explicit-conflict",not conflict["accepted"] and bool(conflict["conflict"]),receipt=conflict)
        e.check("conflict-keeps-accepted-winner",observe()==preserved and state()==before_state)
        w,r=e.advance(w,10,x=1)
        entities=e.inspect(w,"entities"); player=next(row for row in entities if int(row["handle"])==state()[0])
        e.check("speed-patch-changes-native-distance",abs(player["position"][0]-(-1.9))<.03,position=player["position"])
        oldschema=json.loads((self.game/"state-schema.json").read_text())
        schema=copy.deepcopy(oldschema);schema["id"]="relay-yard@v2"
        schema["shape"]["record"].append(dict(name="medals",shape="i64"))
        oldsource=(self.game/"game.fluxr").read_text()
        newsource=oldsource.replace("rec State 24 ","rec State 25 ").replace(" bonus int\n"," bonus int medals int\n").replace("new State 24 ","new State 25 ")
        newsource=newsource.replace("0 0 call layout_version 0 0\n","0 0 call layout_version 0 0 0\n")
        header=oldsource.splitlines()[2]
        oldrec=header.replace("rec State 24", "rec Old 24")
        newrec=header.replace("rec State 24", "rec New 25")+" medals int"
        names=[row["name"] for row in oldschema["shape"]["record"]]
        migration="fluxr 1\n"+oldrec+"\n"+newrec+"\npub migrate 1 state record Old record New ret new New 25 "+" ".join("field state "+name for name in names)+" field state score\n"
        limits=dict(instructions=10000,cells=8192,frames=64)
        spec=dict(source=migration,export="migrate",to=schema,limits=limits,**{"from":oldschema})
        failing=copy.deepcopy(spec)
        failing["source"]=migration.replace("field state score\n","div 1 0\n")
        migrationbase=copy.deepcopy(w); migrationstate=state();migrationentities=e.inspect(w,"entities")
        prepared=e.authoring("prepare_migration",expected=w,source=newsource,game=failing,tasks={},exact_state=True)
        failure=self.authors[0].authoring(dict(op="publish",expected=w,artifact=prepared["artifact"]))
        e.record("response",route="authoring",response=failure)
        e.check("failing-migration-rejected",failure["outcome"]=="error",error=failure["error"])
        e.check("failing-migration-preserves-state-native-and-pin",observe()==migrationbase and state()==migrationstate and e.inspect(w,"entities")==migrationentities)
        prepared=e.authoring("prepare_migration",expected=w,source=newsource,game=spec,tasks={},exact_state=True)
        migrated=e.authoring("publish",expected=w,artifact=prepared["artifact"])
        w=migrated["world"]
        value=state()
        e.check("explicit-schema-migration",w["state_schema_id"]=="relay-yard@v2" and len(value)==25 and value[6:24]==migrationstate[6:24] and value[24]==migrationstate[7],receipt=migrated,state=value)
        w,r=e.advance(w,1)
        restored=e.authoring("rollback",expected=w,artifact=checkpoint)
        w=restored["world"];value=state()
        e.check("rollback-restores-logical-state-with-fresh-handles",w["state_schema_id"]=="relay-yard@v1" and value[2:]==before_state[2:] and value[0]!=before_state[0] and value[1]!=before_state[1],receipt=restored)
        e.authoring("release",artifact=checkpoint)
        e.tools("destroy",expected=w)
        return dict(status="passed",world=w)

    def assets(self):
        e = self.episodes[0]
        w = e.tools("spawn", project="game", seed=7)["world"]
        try:
            w, _ = e.advance(w, 1)
            def request(path):
                return e.authoring("asset", expected=w, operation=dict(op="request", asset_id=7,
                    source=dict(path=path, format="Glb", semantic=True, clips=[], anchors=[])))["ticket"]
            def wait(ticket):
                deadline = time.monotonic()+15
                while True:
                    result = e.authoring("asset", expected=w, operation=dict(op="observe", ticket=ticket))["receipt"]
                    if result["status"] != "Loading":
                        return result
                    if time.monotonic() > deadline:
                        raise TimeoutError("asset import")
                    time.sleep(.005)
            failures = []
            for path in ["missing-qualification.glb", "catalog.json"]:
                base, state = copy.deepcopy(w), e.inspect(w)
                ticket = request(path)
                result = wait(ticket)
                e.check("missing-corrupt-asset-terminal", result["status"] == "Failed", result=result)
                rejected = self.authors[0].authoring(dict(op="asset", expected=w, operation=dict(op="publish", ticket=ticket)))
                e.record("response", route="authoring", response=rejected)
                e.check("invalid-asset-not-published", rejected["outcome"] == "error" and e.observe(w) == base and e.inspect(w) == state)
                failures.append(result)
                # Terminal observations retain their bounded lease until the
                # owner explicitly cancels/releases it, including failed imports.
                e.authoring("asset", expected=w, operation=dict(op="cancel", ticket=ticket))
            base, state = copy.deepcopy(w), e.inspect(w)
            ticket = request("beacon-scene-assets.glb")
            result = wait(ticket)
            e.check("real-replacement-ready", result["status"] == "Ready")
            w = e.authoring("asset", expected=w, operation=dict(op="publish", ticket=ticket))["world"]
            e.check("atomic-asset-generation", w["resource_generation"] != base["resource_generation"] and [decode(v) for v in e.inspect(w)][2:] == [decode(v) for v in state][2:])
            w, _ = e.advance(w, 1)
            return dict(failures=failures, replacement=result, published_world=w)
        finally:
            e.tools("destroy", expected=e.observe(w))

    def close(self):
        for author, episode in zip(self.authors, self.episodes):
            author.close()
            episode.close()
        self.broker.shutdown()
        self.broker.server_close()
        self.thread.join(5)
        code = self.host.close()  # actual EOF owner path, no kill on success
        if code is None:
            self.host.process.terminate()
            self.host.process.wait(10)
            raise RuntimeError("EOF shutdown timed out; forced cleanup is not acceptance")
        self.config.unlink()  # exact owned ephemeral secret, no envelopes retained
        finish = read(self.output / "host-process/finish.json")
        if code != 0 or self.thread.is_alive() or not finish["verified_single_process"] or finish["active_processes"] != 0:
            raise RuntimeError("unsuccessful normal host exit")
        write(self.output / "eof-shutdown.json", dict(scenario="eof-shutdown", run_id=self.run_id,
              status="passed", observations=finish))
        write(self.output / "endpoint-result.json", dict(run_id=self.run_id, host_sha256=self.digest,
              process=finish, process_starts=self.starts, clients=4, author_agents=0,
              shutdown="normal owner EOF after explicit client disconnects"))


def main():
    binary, digest, directory, run_id, *options = sys.argv[1:]
    current = len(options) >= 2 and options[0] == "--current-host"
    game = Path(options[1]) if current else None
    if current:
        options = options[2:]
    if options not in ([], ["--inject-checkpoint-failure"]):
        raise ValueError("unsupported endpoint diagnostic option")
    run = Run(Path(binary), digest, Path(directory), run_id, game=game, current=current)
    try:
        run.scenario("bootstrap", run.bootstrap)
        if options:
            run.scenario("injected-checkpoint-failure", run.injected_checkpoint_failure)
        for case in ["win", "lose_restart", "cover_occlusion"]:
            run.scenario("game-"+case, lambda case=case: run.gameplay(case))
            run.scenario("sealed-"+case, lambda case=case: run.replay(case))
        run.scenario("parallel-cas-isolation", run.parallel)
        run.scenario("invalid-source-effects-budget", run.invalid)
        run.scenario("migration-rollback", run.migration)
        run.scenario("asset-replacement", run.assets)
    finally:
        run.close()


if __name__ == "__main__":
    main()
