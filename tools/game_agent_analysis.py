"""Summarize retained benchmark executions, never authorize or grade candidates.

The audit input must already have been independently authenticated by the
protected evaluator. This script preserves its receipt identity and all raw
attempts. It cannot turn a candidate claim into an accepted suite.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import re

from bench_game_agents import digest, read, save
from game_agent_report import distribution


def memory_bytes(text):
    match = re.match(r"^\s*([0-9.]+)\s*(B|KiB|MiB|GiB)\b", text)
    if not match:
        return None
    return int(float(match[1]) * {"B":1, "KiB":1024, "MiB":1024**2, "GiB":1024**3}[match[2]])


def summarize_execution(path):
    path = Path(path)
    record = read(path, 64*1024*1024)
    directory = path.parent
    rows = []
    requests = directory / "guest/requests.jsonl"
    if requests.exists():
        with requests.open(encoding="utf-8") as stream:
            for line in stream:
                if len(line.encode()) > 1024*1024 or len(rows) >= 2048:
                    raise ValueError("retained request ledger exceeds bound")
                rows.append(json.loads(line))
    groups = {}
    prepared = {}
    decisions = []
    assets = {}
    first_observer_ns = None
    target = record.get("execution", {}).get("first_tick", {}).get("world")
    for row in rows:
        operation = row.get("operation") or {}
        group = row["route"] + ":" + operation.get("op", "session")
        groups.setdefault(group, []).append(row["elapsed_ns"])
        response = row.get("response") or {}
        result = response.get("result") or {}
        if row["route"] == "author" and operation.get("op") == "prepare_patch" and "artifact" in result:
            prepared[str(result["artifact"])] = dict(edits=[e["name"] for e in operation["edits"]],
                setup_injection=operation["edits"] == [dict(receiver=None,name="heal_amount",tail="ret -4")])
        if row["route"] == "author" and operation.get("op") == "publish" and "preparation_ns" in result:
            decisions.append(dict(artifact=operation["artifact"], **prepared.get(str(operation["artifact"]), {}),
                accepted=result["accepted"], conflict=result.get("conflict"), preparation_scope=result.get("preparation_scope"),
                preparation_ns=int(result["preparation_ns"]), publication_ns=int(result["publication_ns"])))
        receipt = result.get("receipt")
        if row["route"] == "author" and operation.get("op") == "asset" and receipt and receipt.get("status") == "Ready":
            assets[operation.get("operation",{}).get("ticket",result.get("ticket"))] = {
                k:receipt.get(k) for k in ["asset_id","status","cpu_ready","device_ready","content_sha256",
                                         "snapshot_ns","decode_ns","upload_ns","publication_ns"]}
        if target and result.get("world") == target and result.get("status") == "completed":
            first_observer_ns = first_observer_ns or row["utc_ns"]
    telemetry = ((record.get("metrics") or [{}])[0]).get("telemetry", {})
    phases = dict(zip(telemetry.get("phase_order", []), telemetry.get("phases", [])))
    resources = directory / "guest/resource-samples.json"
    memory = []
    if resources.exists():
        for sample in read(resources, 4*1024*1024):
            if sample.get("stats"):
                try:
                    stats = json.loads(sample["stats"])
                    value = memory_bytes(stats.get("MemUsage", ""))
                    if value is not None:
                        memory.append(value)
                except (ValueError, TypeError):
                    pass
    outer = directory.parent / "container-samples.jsonl"
    if outer.exists():
        inspect = directory / "guest/container-inspect.json"
        container_id = read(inspect,4*1024*1024)["Id"] if inspect.exists() else None
        for line in outer.read_text(encoding="utf-8").splitlines():
            sample = json.loads(line)
            if container_id is not None and sample.get("id") == container_id:
                value = memory_bytes((sample.get("stats") or {}).get("MemUsage", ""))
                if value is not None:
                    memory.append(value)
    routes = dict(zip(telemetry.get("route_order", []), telemetry.get("producing_routes", [])))
    return dict(trial=record["trial"], kind=record.get("kind"), execution_file=str(path),
        execution_sha256=digest(path), seal_sha256=record.get("seal_sha256"),
        status=record.get("status"), exit_code=record.get("exit_code"), timed_out=record.get("timed_out"),
        error=record.get("error"), submission_hashes=record.get("submission_hashes"),
        request_samples=len(rows), request_latency_ns={k:distribution(v) for k,v in groups.items()},
        first_observer_utc_ns=first_observer_ns,
        execution_elapsed_s=(record["finished_utc_ns"]-record["started_utc_ns"])/1e9,
        actual_host_pid=record.get("execution",{}).get("connection",{}).get("pid"),
        sampled_ticks=sum(len(s.get("ticks",[])) for s in record.get("samples",[])),
        retained_samples=len(record.get("samples",[])),
        structured_decisions=decisions,
        candidate_preparation_ns=distribution([d["preparation_ns"] for d in decisions if not d.get("setup_injection")]),
        candidate_publication_ns=distribution([d["publication_ns"] for d in decisions if not d.get("setup_injection")]),
        asset_ready_receipts=list(assets.values()),
        route_counters=routes, route_attribution="observed" if any(routes.values()) else "unavailable; zero counters do not establish executed routes",
        phases=phases, native_attempts=telemetry.get("native_attempts"),
        native_attempt_duration_samples=telemetry.get("native_attempt_duration_samples"),
        sampled_max_memory_bytes=max(memory) if memory else None, memory_samples=len(memory),
        memory_peak="unknown; periodic samples are not a proven peak",
        provider_usage=record.get("provider_usage"), provider_cost=record.get("cost"))


def analyze(audit, paths, episodes, accounting=None):
    if audit.get("schema") != "fluxr-game-agent-report-v1" or audit.get("scheduled_suites") != 4:
        raise ValueError("independently verified four-suite audit required")
    if type(audit.get("accepted_suites")) is not int or not 0 <= audit["accepted_suites"] <= 4:
        raise ValueError("accepted suite count outside scheduled denominator")
    episode_ids = [e["trial"] for e in episodes]
    if len(episode_ids) != len(set(episode_ids)) or any(t not in {"T1","T2","T3","T4"} for t in episode_ids):
        raise ValueError("duplicate/unregistered episode identity")
    attempts = [summarize_execution(p) for p in paths]
    if any(a["seal_sha256"] != audit["seal_sha256"] for a in attempts):
        raise ValueError("execution/audit workload identity mismatch")
    intervals = [e for e in episodes if e.get("dispatch_utc_ns") is not None and e.get("graded_utc_ns") is not None]
    campaign_s = ((max(e["graded_utc_ns"] for e in intervals)-min(e["dispatch_utc_ns"] for e in intervals))/1e9
                  if len(intervals) == 4 else None)
    for attempt in attempts:
        episode = next((e for e in episodes if e["trial"] == attempt["trial"]), {})
        for field in ["edit_complete_utc_ns", "submitted_utc_ns"]:
            stamp = episode.get(field)
            observed = attempt["first_observer_utc_ns"]
            key = field.removesuffix("_utc_ns") + "_to_first_observer_s"
            attempt[key] = (observed-stamp)/1e9 if stamp is not None and observed is not None and observed >= stamp else None
        attempt["episode"] = episode
    accepted = audit["accepted_suites"]
    native_usage = None
    if accounting is not None:
        actors = accounting["actors"]
        if (accounting.get("schema") != "fluxr-benchmark-native-accounting-v1" or
                accounting.get("model") != "gpt-6.1-sol" or accounting.get("effort") != "high" or
                len(actors) != 6 or len({a["turn"] for a in actors}) != 6 or
                any(a["api_omitted_ids"] or a["api_only_ids"] for a in actors)):
            raise ValueError("incomplete/duplicate native author accounting")
        counters = ["input_tokens","cached_input_tokens","output_tokens","reasoning_output_tokens","total_tokens"]
        for actor in actors:
            c = actor["counters"]
            if (c["total_tokens"] != c["input_tokens"]+c["output_tokens"] or
                    c["cached_input_tokens"] > c["input_tokens"] or c["reasoning_output_tokens"] > c["output_tokens"]):
                raise ValueError("inconsistent native token counter subsets")
        native_usage = dict(source="six exact native turns; unique response counters matched final turn totals by independent coordinator",
            totals={k:sum(a["counters"][k] for a in actors) for k in counters},
            responses=sum(a["recorded_responses"] for a in actors),
            model=accounting["model"],effort=accounting["effort"],actors=actors,
            scope="Includes reused long chat context and compaction; cached/reasoning counters are subsets. Provider billing and tokenizer remain unknown.")
        if any(native_usage["totals"][k] != accounting["combined"][k] for k in counters):
            raise ValueError("native per-turn totals differ from combined receipt")
    return dict(schema="fluxr-game-agent-analysis-v1", seal_sha256=audit["seal_sha256"],
        scheduled_suites=4, independently_accepted_suites=accepted, completion_fraction=accepted/4,
        attempts=attempts, total_retained_request_samples=sum(a["request_samples"] for a in attempts),
        total_retained_tick_samples=sum(a["sampled_ticks"] for a in attempts), campaign_elapsed_s=campaign_s,
        accepted_suites_per_campaign_hour=accepted*3600/campaign_s if campaign_s and campaign_s>0 else None,
        total_provider_tokens=None, total_provider_cost=None, native_author_usage=native_usage,
        tokenizer="unknown unless independently exposed",
        exclusions=[], audit=audit,
        decision_table={
            "FLX-011":"Use measured Decision.preparation_ns/publication_ns and preparation_scope below; separated body-check/link attribution is unavailable. Compare observed candidate preparation with complete author/queue episodes before prioritizing caching.",
            "FLX-029":"Defer native extension: actual execution-route attribution is unavailable when all route counters are zero; eligibility is not execution.",
            "FLX-030":"Use retained real-author failures, diagnostics, retries and author/context cost to decide math/collection ergonomics. These narrow body edits do not test inventory/list updates or new targeting/procedural-placement algorithms; no language addition follows from successful tuning alone.",
            "FLX-031":"Explicit persistent step/state authoring was not an authored workload here. State-preserving reload validates an existing state contract, not the cost/errors of writing state machines. Defer syntax lowering until matched explicit-state authoring evidence exists."},
        limitations=["Four feasibility suites; prior game exposure, repeated multi authors and nominally matched CI VMs confound causal comparisons.",
                     "Observed controller request timings include transport and scheduling. Structured Decision/asset receipt timings are measured separately; body-check/link, actual route and device-frame attribution remain unavailable when unsupported.",
                     "Configured Windows CpuCount=2 allocation; qualification guest reports four visible processors. No affinity proof.",
                     "Warm means eight prior baseline ticks in the same process, not a controlled OS cold cache.",
                     "All failed/incomplete scheduled attempts remain; real outcomes require the independent authenticated audit.",
                     "No equivalent qualified Rust edit/build/run control; no universal token ratio or speedup claim."])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--audit", type=Path, required=True)
    parser.add_argument("--episodes", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--accounting", type=Path)
    parser.add_argument("executions", type=Path, nargs="+")
    args = parser.parse_args()
    result = analyze(read(args.audit, 4*1024*1024), args.executions, read(args.episodes, 4*1024*1024),
                     read(args.accounting,4*1024*1024) if args.accounting else None)
    result["audit_sha256"] = digest(args.audit)
    result["episodes_sha256"] = digest(args.episodes)
    result["native_accounting_sha256"] = digest(args.accounting) if args.accounting else None
    save(args.output, result)
    print(json.dumps({k:result[k] for k in ["scheduled_suites","independently_accepted_suites","total_retained_request_samples","campaign_elapsed_s"]}))


if __name__ == "__main__":
    main()
