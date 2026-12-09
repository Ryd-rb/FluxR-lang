"""Fixture-only integrity tests. These are never counted as live episodes."""
import copy
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import bench_game_agents as bench
import game_agent_report as report


class Integrity(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.seal = bench.seal(Path(self.tmp.name) / "seal")

    def tearDown(self):
        self.tmp.cleanup()

    def attempt(self, **kw):
        return dict(trial="T1", attempt=1, seal_sha256=self.seal["seal_sha256"], exit_code=0,
                    timed_out=False, provider_usage=None, **kw)

    def errors(self, attempts):
        return {f["error"] for f in report.audit(self.seal, attempts, {})["findings"]}

    def test_missing_duplicate_attempts_and_usage(self):
        a = self.attempt()
        errors = self.errors([a, a])
        self.assertTrue({"missing_attempt", "duplicate_attempt", "usage_unknown"} <= errors)
        self.assertEqual(report.audit(self.seal, [], {})["scheduled_suites"], 4)

    def test_sequence_nonzero_timeout_and_changed_workload(self):
        a = self.attempt()
        a.update(attempt=2, exit_code=9, timed_out=True, seal_sha256="other")
        self.assertTrue({"missing_attempt_in_sequence", "nonzero_or_unknown_exit", "timeout", "altered_workload_identity"} <= self.errors([a]))

    def test_candidate_claim_is_not_outcome(self):
        self.assertIn("false_candidate_success", self.errors([self.attempt(claimed_success=True)]))

    def test_workload_tamper(self):
        changed = copy.deepcopy(self.seal)
        changed["trials"][0]["mode"] = "single"
        with self.assertRaisesRegex(ValueError, "altered seal"):
            bench.verify_seal(changed)

    def test_bounded_candidates_and_paths(self):
        value = dict(trial="T1", role="B", edits=[dict(name=n, tail="ret 14") for n in ["cooldown", "player_speed"]],
                     asset=dict(asset_id=7, path="cue-6.wav"))
        bench.validate_candidate(value, "T1", "B")
        for mutation in [dict(asset=dict(asset_id=7, path="../private")),
                         dict(command="candidate.exe"), dict(edits=[dict(name="player_speed", tail="x"*8193)])]:
            with self.assertRaises(ValueError):
                bench.validate_candidate({**value, **mutation}, "T1", "B")

    def fixture(self):
        world = dict(world_id="w", session_id="s", tick="4", code_revision={"snapshot":"new"})
        sample = dict(world={**world, "tick":"6"}, state=[{"u64":1},{"list":[{"u64":2}]},{"i64":3}], scene=[], entities=[])
        record = dict(trial="T1", kind="real_submission_execution", status="executed_pending_independent_grade", exit_code=0,
            timed_out=False, seal_sha256=self.seal["seal_sha256"], submission_hashes=["a","b"],
            execution=dict(publication=world, first_tick=dict(world={**world,"tick":"5"})), samples=[sample], last_world=sample["world"])
        return record, sample

    def grade(self, record, expected, coverage=None):
        return report.grade_game_execution(record, expected, coverage or {k:[0] for k in report.WORKLOADS},
            seal_sha256=self.seal["seal_sha256"], submission_hashes=["a","b"], execution_sha256="exec", key=b"fixture-only")

    def test_independent_grade_and_authenticated_binding(self):
        record, sample = self.fixture()
        grade = self.grade(record, [sample])
        self.assertTrue(grade["accepted"])
        self.assertTrue(report.verify_grade(grade, b"fixture-only"))
        grade["accepted"] = False
        self.assertFalse(report.verify_grade(grade, b"fixture-only"))

    def test_stale_observation_and_false_semantics(self):
        record, sample = self.fixture()
        expected = copy.deepcopy(sample)
        record["samples"][0]["world"]["tick"] = "4"
        self.assertIn("stale_observation", self.grade(record,[expected])["reasons"])
        record["samples"][0]["state"][2] = {"i64":99}
        self.assertIn("independent_outcome_mismatch", self.grade(record,[expected])["reasons"])

    def test_missing_coverage_and_no_reference_in_live_count(self):
        record, sample = self.fixture()
        record["kind"] = "trusted_reference"
        grade = self.grade(record,[sample],{"camera":[0]})
        self.assertTrue({"not_real_submission", "missing_workload_coverage"} <= set(grade["reasons"]))

    def test_immutable_submission_exclusive(self):
        src, dst = Path(self.tmp.name)/"input.json", Path(self.tmp.name)/"retained.json"
        src.write_text(json.dumps(dict(trial="T1",role="A",asset=None,edits=[dict(name=n,tail="ret 1") for n in bench.ALLOWED["A"]])))
        receipt = bench.immutable_submission(src,dst,"T1","A")
        self.assertEqual(receipt["sha256"], hashlib.sha256(src.read_bytes()).hexdigest())
        with self.assertRaises(FileExistsError):
            bench.immutable_submission(src,dst,"T1","A")

    def test_invalid_submission_is_retained_and_unqualified_run_is_blocked(self):
        src, dst = Path(self.tmp.name)/"bad.json", Path(self.tmp.name)/"bad-retained.json"
        src.write_text('{"command":"native.exe"}')
        receipt = bench.immutable_submission(src,dst,"T1","A")
        self.assertEqual(receipt["status"], "rejected")
        self.assertEqual(src.read_bytes(), dst.read_bytes())
        with self.assertRaisesRegex(ValueError, "qualification"):
            bench.verify_qualification({},dict(host_sha256="h",image="i"))

    def test_handle_normalization_preserves_equal_gameplay_integers(self):
        record, sample = self.fixture()
        sample["state"][2] = {"u64":1}
        normalized = report.normalize(sample)
        self.assertEqual(normalized["state"][2], {"u64":1})
        self.assertEqual(normalized["state"][0], {"entity_handle":"entity_slot_0"})

    def test_wire_counter_cursor_is_converted_to_integer(self):
        class Host:
            def __init__(self): self.offsets=[]
            def request(self, route, op):
                self.offsets.append(op["query"]["offset"])
                if len(self.offsets)==1:
                    return dict(world={},telemetry=dict(events=[{}]*4,next_cursor="4"))
                return dict(world={},telemetry=dict(events=[],next_cursor="4"))
        host=Host();session=bench.Session(host);session.world={}
        session.telemetry()
        self.assertEqual(host.offsets,[0,4])
        self.assertTrue(all(type(v) is int for v in host.offsets))


if __name__ == "__main__":
    unittest.main()
