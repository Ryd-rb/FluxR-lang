"""Independent outcome comparison and denominator-preserving episode audit.

Expected observations and grader authentication material belong to the separate
trusted evaluator. A candidate's claimed status cannot create a valid grade.
"""
from __future__ import annotations

import argparse
import copy
import hashlib
import hmac
import json
from pathlib import Path
import statistics
import tomllib

from bench_game_agents import MANIFEST, canonical, digest, read, save, verify_seal

WORKLOADS = {"camera", "enemy", "bug_repair", "stateful_reload", "asset", "disjoint_conflicting"}


def normalize(sample):
    state = sample["state"]
    handles = [state[0]["u64"]] + [v["u64"] for v in state[1]["list"]]
    mapping = {str(h): "entity_slot_"+str(i) for i, h in enumerate(handles)}

    # Only the released Relay Yard schema's declared entity slots are normalized.
    # An equal integer in gameplay/scene data must remain an integer.
    result = copy.deepcopy({name: sample[name] for name in ["state", "scene", "entities"]})
    result["state"][0] = {"entity_handle": "entity_slot_0"}
    result["state"][1] = {"list": [{"entity_handle": "entity_slot_"+str(i+1)} for i in range(len(handles)-1)]}
    for entity in result["entities"]:
        if str(entity["handle"]) not in mapping:
            raise ValueError("entity absent from declared state handle slots")
        entity["handle"] = mapping[str(entity["handle"])]
    return result


def grade_game_execution(record, expected, coverage, *, seal_sha256, submission_hashes, execution_sha256, key):
    """Called exclusively by protected evaluator AFTER immutable submission.

    'expected' is independently generated trusted-reference data, never a path
    supplied by a candidate. Coverage maps each obligation to actual sample
    indices/evidence; absence blocks acceptance even when samples match.
    """
    reasons = []
    if record.get("kind") != "real_submission_execution":
        reasons.append("not_real_submission")
    if record.get("status") != "executed_pending_independent_grade" or record.get("exit_code") != 0 or record.get("timed_out"):
        reasons.append("execution_failed_or_incomplete")
    if record.get("seal_sha256") != seal_sha256 or record.get("submission_hashes") != submission_hashes:
        reasons.append("identity_mismatch")
    samples = record.get("samples", [])
    if not samples or len(samples) != len(expected):
        reasons.append("missing_samples")
    elif [normalize(s) for s in samples] != [normalize(s) for s in expected]:
        reasons.append("independent_outcome_mismatch")
    if len(samples) == len(expected) and any(
        any(s["world"].get(k) != e["world"].get(k) for k in
            ["tick", "resource_generation", "state_schema_id", "state_revision"])
        for s, e in zip(samples, expected)):
        reasons.append("independent_progression_mismatch")
    if set(coverage) != WORKLOADS or any(not coverage[k] for k in coverage):
        reasons.append("missing_workload_coverage")
    execution = record.get("execution", {})
    publication = execution.get("publication", {})
    first = execution.get("first_tick", {}).get("world", {})
    last_tick = int(publication.get("tick", -1))
    if (not publication or first.get("code_revision") != publication.get("code_revision") or
            int(first.get("tick", -1)) != last_tick + 1):
        reasons.append("stale_first_observer")
    last_tick += 1
    for sample in samples:
        world = sample["world"]
        if (world.get("code_revision") != publication.get("code_revision") or
                world.get("world_id") != publication.get("world_id") or
                world.get("session_id") != publication.get("session_id") or int(world["tick"]) <= last_tick):
            reasons.append("stale_observation")
            break
        last_tick = int(world["tick"])
    grade = dict(schema="fluxr-game-agent-grade-v1", trial=record["trial"],
                 seal_sha256=seal_sha256, submission_hashes=submission_hashes,
                 execution_sha256=execution_sha256, accepted=not reasons, reasons=reasons,
                 coverage=coverage, expected_samples=len(expected), actual_samples=len(samples),
                 final_world=record.get("last_world"))
    grade["evaluator_mac"] = hmac.new(key, canonical(grade), hashlib.sha256).hexdigest()
    return grade


def verify_grade(grade, key):
    body = {k: v for k, v in grade.items() if k != "evaluator_mac"}
    return hmac.compare_digest(grade.get("evaluator_mac", ""), hmac.new(key, canonical(body), hashlib.sha256).hexdigest())


def audit(sealed, attempts, grades, *, key=None):
    verify_seal(sealed)
    trials = sealed["trials"]
    ids = {t["id"] for t in trials}
    seen = set()
    duplicates = set()
    findings = []
    by_trial = {i: [] for i in ids}
    for attempt in attempts:
        pair = (attempt.get("trial"), attempt.get("attempt"))
        if pair in seen:
            findings.append(dict(trial=pair[0], error="duplicate_attempt"))
            duplicates.add(pair)
        seen.add(pair)
        if pair[0] not in ids or pair[1] not in {1, 2}:
            findings.append(dict(trial=pair[0], error="unregistered_attempt"))
            continue
        by_trial[pair[0]].append(attempt)
        if attempt.get("seal_sha256") != sealed["seal_sha256"]:
            findings.append(dict(trial=pair[0], error="altered_workload_identity"))
        if attempt.get("exit_code") != 0:
            findings.append(dict(trial=pair[0], error="nonzero_or_unknown_exit"))
        if attempt.get("timed_out"):
            findings.append(dict(trial=pair[0], error="timeout"))
        if attempt.get("provider_usage") is None:
            findings.append(dict(trial=pair[0], error="usage_unknown"))
    results = []
    for trial in trials:
        trial_id = trial["id"]
        current = sorted(by_trial[trial_id], key=lambda a: a["attempt"])
        if not current:
            findings.append(dict(trial=trial_id, error="missing_attempt"))
        elif [a["attempt"] for a in current] != list(range(1, len(current)+1)):
            findings.append(dict(trial=trial_id, error="missing_attempt_in_sequence"))
        accepted = False
        for attempt in current:
            grade = grades.get(attempt.get("execution_sha256"))
            valid = ((trial_id, attempt["attempt"]) not in duplicates and
                     key is not None and grade is not None and verify_grade(grade, key) and
                     grade["trial"] == trial_id and grade["seal_sha256"] == sealed["seal_sha256"] and
                     grade["submission_hashes"] == attempt.get("submission_hashes") and
                     grade["execution_sha256"] == attempt.get("execution_sha256") and
                     attempt.get("exit_code") == 0 and not attempt.get("timed_out") and
                     attempt.get("seal_sha256") == sealed["seal_sha256"])
            if attempt.get("claimed_success") and not (valid and grade["accepted"]):
                findings.append(dict(trial=trial_id, error="false_candidate_success"))
            accepted |= bool(valid and grade["accepted"])
        results.append(dict(trial=trial_id, mode=trial["mode"], cache=trial["cache"],
                            attempts=len(current), status="accepted" if accepted else "incomplete_or_failed"))
    return dict(schema="fluxr-game-agent-report-v1", seal_sha256=sealed["seal_sha256"],
                scheduled_suites=len(trials), accepted_suites=sum(r["status"] == "accepted" for r in results),
                results=results, findings=findings,
                provider_usage="unknown" if any(a.get("provider_usage") is None for a in attempts) or not attempts else "see raw attempts",
                latency_claim="actual raw request samples only; no GPU frame visibility claim",
                uncertainty="four feasibility suites, prior exposure, shared hardware/queue and learning confounds; no causal speedup")


def distribution(values):
    if not values:
        return dict(n=0, median=None, p95=None)
    values = sorted(values)
    return dict(n=len(values), median=statistics.median(values), p95=values[max(0, (95*len(values)+99)//100-1)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("seal", type=Path)
    parser.add_argument("attempts", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    # CLI intentionally cannot self-authorize grades from candidate files.
    result = audit(read(args.seal), read(args.attempts, 4*1024*1024), {})
    save(args.output, result)
    print(json.dumps(result))


if __name__ == "__main__":
    main()
