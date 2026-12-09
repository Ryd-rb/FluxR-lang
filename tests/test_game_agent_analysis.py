"""Scalar report contracts only; no images or fabricated live outcomes."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/"tools"))
import game_agent_analysis as analysis


class Analysis(unittest.TestCase):
    def test_native_usage_counts_turns_once_and_preserves_subsets(self):
        counters=dict(input_tokens=100,cached_input_tokens=80,output_tokens=20,reasoning_output_tokens=5,total_tokens=120)
        actors=[dict(turn=str(i),api_omitted_ids=0,api_only_ids=0,recorded_responses=2,counters=counters) for i in range(6)]
        receipt=dict(schema="fluxr-benchmark-native-accounting-v1",model="gpt-6.1-sol",effort="high",actors=actors,
                     combined={k:6*v for k,v in counters.items()})
        audit=dict(schema="fluxr-game-agent-report-v1",scheduled_suites=4,accepted_suites=0,seal_sha256="s")
        result=analysis.analyze(audit,[],[],receipt)
        self.assertEqual(result["native_author_usage"]["totals"]["total_tokens"],720)
        self.assertEqual(result["native_author_usage"]["totals"]["cached_input_tokens"],480)
        self.assertIsNone(result["total_provider_cost"])
        receipt["actors"].append(actors[0])
        with self.assertRaises(ValueError): analysis.analyze(audit,[],[],receipt)

    def test_memory_samples_do_not_claim_peak(self):
        self.assertEqual(analysis.memory_bytes("12.5MiB / 2GiB"),13107200)
        self.assertIsNone(analysis.memory_bytes("unknown"))

    def test_retains_denominator_and_full_campaign_interval(self):
        with tempfile.TemporaryDirectory() as tmp:
            paths=[]
            for i in range(4):
                path=Path(tmp)/f"T{i+1}.json"
                path.write_text(json.dumps(dict(trial=f"T{i+1}",seal_sha256="s",started_utc_ns=10**9,finished_utc_ns=2*10**9,
                    status="failed",provider_usage=None,cost=None)))
                paths.append(path)
            audit=dict(schema="fluxr-game-agent-report-v1",scheduled_suites=4,accepted_suites=0,seal_sha256="s")
            episodes=[dict(trial=f"T{i+1}",dispatch_utc_ns=10**9,graded_utc_ns=21*10**9) for i in range(4)]
            result=analysis.analyze(audit,paths,episodes)
            self.assertEqual(result["scheduled_suites"],4)
            self.assertEqual(len(result["attempts"]),4)
            self.assertEqual(result["campaign_elapsed_s"],20)
            self.assertEqual(result["completion_fraction"],0)
            self.assertIsNone(result["total_provider_tokens"])

    def test_request_samples_are_calls_and_zero_routes_are_unknown(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory=Path(tmp);(directory/"guest").mkdir()
            path=directory/"execution.json"
            path.write_text(json.dumps(dict(trial="T1",started_utc_ns=0,finished_utc_ns=1000,
                metrics=[dict(telemetry=dict(route_order=["portable"],producing_routes=[0]))])))
            rows=[dict(route="tools",operation=dict(op="step",ticks=128),elapsed_ns=t,response={}) for t in [100,300]]
            (directory/"guest/requests.jsonl").write_text("\n".join(json.dumps(r) for r in rows))
            result=analysis.summarize_execution(path)
            self.assertEqual(result["request_latency_ns"]["tools:step"],dict(n=2,median=200.0,p95=300))
            self.assertTrue(result["route_attribution"].startswith("unavailable"))
            self.assertEqual(result["memory_peak"],"unknown; periodic samples are not a proven peak")

    def test_structured_decision_and_asset_timings_survive_missing_phase_counters(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory=Path(tmp);(directory/"guest").mkdir()
            path=directory/"execution.json"
            path.write_text(json.dumps(dict(trial="T1",started_utc_ns=0,finished_utc_ns=1000)))
            rows=[dict(route="author",operation=dict(op="prepare_patch",edits=[dict(receiver=None,name="cooldown",tail="ret 14")]),elapsed_ns=100,
                       response=dict(result=dict(artifact=1))),
                  dict(route="author",operation=dict(op="publish",artifact=1),elapsed_ns=50,response=dict(result=dict(accepted=True,preparation_ns="80",publication_ns="20",preparation_scope="structural_and_runtime_candidate"))),
                  dict(route="author",operation=dict(op="asset",operation=dict(op="observe",ticket="a")),elapsed_ns=10,response=dict(result=dict(ticket="a",receipt=dict(status="Ready",snapshot_ns=5,decode_ns=6,upload_ns=0,publication_ns=1,device_ready=False))))]
            (directory/"guest/requests.jsonl").write_text("\n".join(json.dumps(r) for r in rows))
            result=analysis.summarize_execution(path)
            self.assertEqual(result["candidate_preparation_ns"]["median"],80)
            self.assertEqual(result["candidate_publication_ns"]["median"],20)
            self.assertEqual(result["structured_decisions"][0]["preparation_scope"],"structural_and_runtime_candidate")
            self.assertEqual(result["asset_ready_receipts"][0]["decode_ns"],6)


if __name__=="__main__":
    unittest.main()
