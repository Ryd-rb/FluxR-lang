"""Driver correctness only; canned replies do not qualify game or real authors."""
import json
from pathlib import Path
import tempfile
import unittest

from endpoint import Episode, Rejected, StepFailed, decode, snapshot


class Replies:
    client_id = "driver-fixture"

    def __init__(self, replies):
        self.replies = iter(replies)
        self.operations = []

    def tools(self, operation):
        self.operations.append(operation)
        return next(self.replies)


def ok(result):
    return dict(outcome="ok", result=result, error=None)


class DriverChecks(unittest.TestCase):
    def episode(self, replies):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        ledger = Path(root.name) / "attempt.jsonl"
        client = Replies(replies)
        episode = Episode(client, ledger, "unit fixture")
        self.addCleanup(episode.close)
        return episode, client, ledger

    def test_complete_input_bits_and_bounds(self):
        value = snapshot(x=-0.0, z=1.0, action=-1.0)
        self.assertEqual(value["axes"], [0x80000000, 0x3f800000, 0, 0xbf800000])
        self.assertEqual(value["held"], value["pressed"] | value["released"])
        for bad in (float("nan"), float("inf"), 1.01, -1.01):
            with self.assertRaises(ValueError):
                snapshot(x=bad)

    def test_observation_decoder_keeps_binary32_value(self):
        self.assertEqual(decode({"record": [{"i64": 10}, {"f32": 0x3fc00000},
                                           {"list": [{"u64": 25}]}]}), [10, 1.5, [25]])
        with self.assertRaises(ValueError):
            decode({"f32": 0, "i64": 0})

    def test_partial_failed_step_is_retained_and_never_accepted(self):
        pin = dict(tick="0")
        partial = dict(status="failed", fault=dict(code="trap"), completed_ticks=1,
                       requested_ticks=3, world=dict(tick="1"), ticks=[dict(tick="1")])
        episode, client, ledger = self.episode([
            ok(dict(world=pin)), ok(dict(ticket=7)), ok(partial), ok(dict(released=7))])
        with self.assertRaises(StepFailed) as error:
            episode.advance(pin, 3, x=1)
        self.assertEqual(error.exception.result["world"], dict(tick="1"))
        self.assertEqual(error.exception.result["completed_ticks"], 1)
        self.assertEqual([x["op"] for x in client.operations], ["input", "step", "poll", "release"])
        records = [json.loads(line) for line in ledger.read_text().splitlines()]
        self.assertTrue(any(r.get("response", {}).get("result") == partial for r in records))

    def test_expected_rejection_requires_exact_error_and_outcome(self):
        episode, _, _ = self.episode([ok(dict(passed=True))])
        with self.assertRaises(AssertionError):
            episode.request("tools", dict(op="assert"), expected_error="stale")
        episode, _, _ = self.episode([dict(outcome="error", result=None, error=dict(code="stale"))])
        episode.request("tools", dict(op="assert"), expected_error="stale")

    def test_pages_cannot_mix_committed_pins(self):
        episode, _, _ = self.episode([
            ok(dict(world=dict(tick="1"), items=[1], truncated=True, next_offset=1)),
            ok(dict(world=dict(tick="2"), items=[2], truncated=False, next_offset=2))])
        with self.assertRaises(AssertionError):
            episode.inspect(dict(tick="1"))

    def test_unexpected_error_is_never_a_success(self):
        episode, _, _ = self.episode([
            dict(outcome="error", result=None, error=dict(code="unauthorized"))])
        with self.assertRaises(Rejected):
            episode.tools("observe", world={})

    def test_unknown_completion_is_not_terminal_or_released(self):
        episode, client, _ = self.episode([
            ok(dict(status="completionunknown")),
            ok(dict(status="completed")), ok(dict(released=3))])
        result = episode.settle(3)
        self.assertEqual(result["status"], "completed")
        self.assertEqual([x["op"] for x in client.operations], ["poll", "poll", "release"])

    def test_cancelled_full_prefix_is_not_gameplay_success(self):
        pin = dict(tick="0")
        episode, _, _ = self.episode([
            ok(dict(world=pin)), ok(dict(ticket=2)),
            ok(dict(status="cancelled", fault=None, completed_ticks=1)), ok(dict(released=2))])
        with self.assertRaises(AssertionError):
            episode.advance(pin, 1)


if __name__ == "__main__":
    unittest.main()
