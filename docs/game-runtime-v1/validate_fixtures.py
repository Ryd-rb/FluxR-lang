#!/usr/bin/env python3
"""Validate FLX-001 contract examples; no host/runtime behavior is exercised."""
from copy import deepcopy
import json
from pathlib import Path
import re


ROOT = Path(__file__).resolve().parent
MAX_U64 = (1 << 64) - 1
KEYWORDS = {
    "$schema", "$id", "$defs", "title", "$ref", "type", "properties",
    "required", "additionalProperties", "oneOf", "const", "enum", "pattern",
    "minLength", "maxLength", "minimum", "maximum", "items", "minItems", "maxItems",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def load(name):
    def reject_constant(value):
        raise ValueError(f"nonfinite JSON value: {value}")
    return json.loads((ROOT / name).read_text(encoding="utf-8"),
                      object_pairs_hook=unique_object, parse_constant=reject_constant)


def audit_schema(schema):
    """Fail closed if someone extends the schema beyond this checker."""
    require(not set(schema) - KEYWORDS, f"unsupported schema keyword: {set(schema) - KEYWORDS}")
    for key in ("properties", "$defs"):
        for child in schema.get(key, {}).values():
            audit_schema(child)
    for child in schema.get("oneOf", []):
        audit_schema(child)
    if "items" in schema:
        audit_schema(schema["items"])


def validate(value, schema, document, path="$ "):
    """Only the declared JSON Schema subset used by protocol.schema.json."""
    if "$ref" in schema:
        name = schema["$ref"].removeprefix("#/$defs/")
        require(schema["$ref"] == "#/$defs/" + name, "unsupported schema reference")
        validate(value, document["$defs"][name], document, path)
        if name == "Counter":
            require(int(value) <= MAX_U64, f"{path}: u64 overflow")
        return
    if "oneOf" in schema:
        passed, failures = 0, []
        for choice in schema["oneOf"]:
            try:
                validate(value, choice, document, path)
                passed += 1
            except ValueError as error:
                failures.append(str(error))
        require(passed == 1, f"{path}: oneOf matched {passed}; {'; '.join(failures)}")
    if "const" in schema:
        require(value == schema["const"], f"{path}: const differs")
    if "enum" in schema:
        require(value in schema["enum"], f"{path}: enum differs")
    kind = schema.get("type")
    types = {"object": dict, "array": list, "string": str,
             "integer": int, "boolean": bool, "null": type(None)}
    if kind:
        require(type(value) is types[kind], f"{path}: wrong type {kind}")
    if kind == "object":
        require(set(schema.get("required", [])) <= set(value), f"{path}: missing fields")
        fields = schema.get("properties", {})
        if schema.get("additionalProperties") is False:
            require(not set(value) - set(fields), f"{path}: unknown fields")
        for key in value:
            if key in fields:
                validate(value[key], fields[key], document, path + "." + key)
    if kind == "array":
        require(schema.get("minItems", 0) <= len(value) <= schema.get("maxItems", MAX_U64),
                f"{path}: array bounds")
        for index, item in enumerate(value):
            validate(item, schema["items"], document, f"{path}[{index}]")
    if kind == "string":
        require(schema.get("minLength", 0) <= len(value) <= schema.get("maxLength", MAX_U64),
                f"{path}: string bounds")
        if "pattern" in schema:
            require(re.fullmatch(schema["pattern"], value) is not None, f"{path}: pattern differs")
    if kind == "integer":
        require(schema.get("minimum", -MAX_U64) <= value <= schema.get("maximum", MAX_U64),
                f"{path}: integer bounds")


def code_invariants(code):
    names = [module["name"] for module in code["modules"]]
    require(names == sorted(set(names)), "module pins must be sorted and unique")


def context(world, task=None):
    return {"world": deepcopy(world), "task": deepcopy(task)}


def advance(world, key):
    require(int(world[key]) < MAX_U64, f"{key}: u64 exhaustion")
    world[key] = str(int(world[key]) + 1)


def check_scenario(value, schema):
    validate(value, schema, schema)
    initial = value["initial"]
    require(initial["task"] is None, "initial context must be a world")
    live = initial["world"]["world_id"]
    worlds = {live: deepcopy(initial["world"])}
    counters = {live: {"score": 0}}
    tasks, candidates, receipts = {}, {}, {}
    steps = set()
    conflicts = duplicates = stale = 0
    for exchange in value["exchanges"]:
        request, response = exchange["request"], exchange["response"]
        key, input_pin, operation = request["request_id"], request["input"], request["operation"]
        kind = operation["kind"]
        require(response["request_id"] == key, "response association differs")
        require(response["input"] == input_pin, "response input was relabelled")
        require(request["origin"] == ("host_worker" if kind in {"task_step", "source_prepare", "fork"} else "client"),
                "origin must identify trusted host worker proposals")
        if key in receipts:
            require(exchange == receipts[key], "duplicate must return exact retained response")
            duplicates += 1
            continue
        receipts[key] = deepcopy(exchange)
        source_world = input_pin["world"]
        wid = source_world["world_id"]
        require(wid in worlds, "unknown world")
        require(source_world["session_id"] == initial["world"]["session_id"], "cross-session input")
        code_invariants(source_world["code_revision"])
        world = worlds[wid]
        expected_observed = context(world)
        expected_value = None
        if kind == "source_prepare":
            require(source_world == world and input_pin["task"] is None, "source base stale")
            require(operation["base_snapshot"] == world["code_revision"]["program_snapshot"],
                    "source snapshot guard differs")
            require(operation["candidate_id"] not in candidates, "candidate identity reused")
            code_invariants(operation["candidate_code"])
            old_modules = {m["name"]: m for m in world["code_revision"]["modules"]}
            for module in operation["candidate_code"]["modules"]:
                require(module["name"] in old_modules and
                        module["native_digest"] == old_modules[module["name"]]["native_digest"],
                        "native identity changed; separate host build required")
            candidates[operation["candidate_id"]] = deepcopy(operation["candidate_code"])
            require(response["status"] == "ok" and not response["logical_commit"] and
                    response["phase"] == "checking", "source candidate registration behavior")
            expected_value = {"kind": "candidate", "candidate_id": operation["candidate_id"],
                              "code_revision": operation["candidate_code"]}
        elif kind == "fork":
            require(source_world == world and input_pin["task"] is None, "fork input stale")
            new_id = operation["new_world_id"]
            require(new_id not in worlds, "world identity reused")
            snapshot = operation["service_snapshot"]
            require(snapshot["input"] == input_pin, "service snapshot input differs")
            require(operation["candidate_id"] in candidates, "unknown fork candidate")
            fork = deepcopy(world)
            fork["world_id"] = new_id
            fork["code_revision"] = deepcopy(candidates[operation["candidate_id"]])
            worlds[new_id] = fork
            objects = snapshot["objects"]
            require(len({o["logical_id"] for o in objects}) == len(objects), "duplicate logical resource")
            counters[new_id] = {o["logical_id"]: o["counter"] for o in objects}
            require(counters[new_id] == counters[wid], "fork changed logical state")
            translations = operation["translation"]
            require({t["logical_id"] for t in translations} == set(counters[new_id]) and
                    len(translations) == len(counters[new_id]), "resource translation inventory differs")
            for translation in translations:
                for side, owner in (("source", world), ("target", fork)):
                    handle = translation[side]
                    require(all(handle[field] == owner[field] for field in
                                ("session_id", "world_id", "resource_generation")),
                            "resource translation handle has wrong owner/incarnation")
                require(translation["source"] != translation["target"],
                        "resource translation must issue fresh world-scoped handles")
            require(len({t["target"]["slot"] for t in translations}) == len(translations),
                    "resource translation aliases mutable slots")
            expected_observed = context(fork)
            expected_value = {"kind": "world", "created_world_id": new_id}
        elif kind == "task_submit":
            require(source_world == world and input_pin["task"] is None, "admission input stale")
            task = response["observed"]["task"]
            require(task is not None and task["task_id"] not in tasks, "task ID reused")
            require(task["task_generation"] == "0" and task["step_sequence"] == "0", "new task pin")
            tasks[task["task_id"]] = {"pin": deepcopy(task), "world": wid,
                                      "schema": operation["state"]["schema_id"], "lifecycle": "queued"}
            advance(world, "state_revision")
            expected_observed = context(world, task)
            expected_value = {"kind": "task", "lifecycle": "queued"}
        elif kind == "task_step":
            pin = input_pin["task"]
            require(pin is not None and pin["task_id"] in tasks, "unknown task")
            task = tasks[pin["task_id"]]
            require(task["world"] == wid, "task belongs to another world")
            if source_world != world or pin != task["pin"]:
                require(response["status"] == "stale_result" and not response["logical_commit"]
                        and response["retry"] == "new_execution", "stale result must be discarded")
                expected_observed = context(world, task["pin"])
                require(response["value"]["kind"] == "failure" and
                        response["value"]["reason"] in {"state", "task"}, "stale reason")
                stale += 1
            else:
                require(task["lifecycle"] in {"queued", "runnable"}, "task cannot run without wakeup")
                returned = operation["returned"]
                blob = returned.get("next_state", returned.get("result"))
                require(blob["schema_id"] == task["schema"], "task state schema differs")
                for index, command in enumerate(returned["commands"]):
                    require(command["command_index"] == str(index), "command indices must be contiguous")
                    require(command["logical_id"] in counters[wid], "unknown logical resource")
                    if command["op"] == "memory_add":
                        counters[wid][command["logical_id"]] += command["value"]
                task["lifecycle"] = {"continue": "runnable", "waiting": "waiting", "done": "done"}[returned["kind"]]
                advance(task["pin"], "step_sequence")
                advance(world, "state_revision")
                expected_observed = context(world, task["pin"])
                expected_value = {"kind": "step", "returned": returned}
                steps.add(returned["kind"])
        elif kind == "promote":
            candidate_id = operation["candidate_id"]
            require(candidate_id in candidates, "unknown candidate")
            exp = operation["experiment"]
            exp_id = exp["world"]["world_id"]
            require(exp_id != wid and exp["world"] == worlds[exp_id], "experiment evidence stale")
            require(exp["world"]["code_revision"] == candidates[candidate_id], "experiment ran wrong candidate")
            if source_world != world:
                require(response["status"] == "conflict" and not response["logical_commit"] and
                        response["phase"] == "publication" and response["retry"] == "recapture",
                        "publication CAS must reject competing proposal")
                require(response["value"]["kind"] == "failure" and
                        response["value"]["reason"] == "publication", "publication conflict reason")
                conflicts += 1
            else:
                require(operation["migration"] is None, "fixture only exercises same-schema code promotion")
                world["code_revision"] = deepcopy(candidates[candidate_id])
                for counter in ("publication_epoch", "state_revision", "resource_generation"):
                    advance(world, counter)
                expected_observed = context(world)
                expected_value = {"kind": "published", "candidate_id": candidate_id}
        else:
            raise ValueError(f"operation not modeled in this fixture: {kind}")
        if expected_value is not None:
            require(response["status"] == "ok" and response["retry"] == "none", f"{kind} outcome differs")
            require(response["logical_commit"] == (kind != "source_prepare"), f"{kind} commit differs")
            require(response["value"] == expected_value, f"{kind} returned value differs")
        require(response["observed"] == expected_observed, f"{key}: observed context differs")
    require(set(worlds) == {live, "exp_a", "exp_b"}, "scenario requires exactly two experiments")
    require(counters == {live: {"score": 0}, "exp_a": {"score": 1}, "exp_b": {"score": 2}},
            "isolation or code-only promotion violated")
    require(steps == {"continue", "waiting", "done"}, "missing successful step variant")
    require(conflicts == duplicates == stale == 1, "missing publication/duplicate/stale scenario")
    return len(value["exchanges"])


RACE_IDS = {
    "stale_code", "changed_dependency", "overlapping_source", "disjoint_source",
    "stale_state", "cancel_before_completion", "completion_before_cancel",
    "remove_recreate", "task_id_reuse", "duplicate_request", "duplicate_key_changed_bytes",
    "migration_failure", "migration_state_progress", "code_aba", "rollback_late_job",
    "resource_delete_recreate", "effect_failure_after_commit", "capacity_reservation_failure",
    "fuel_exhaustion", "request_ledger_full",
}


def main():
    schema, scenario = load("protocol.schema.json"), load("scenario.json")
    audit_schema(schema)
    count = check_scenario(scenario, schema)
    races = load("races.json")
    require(set(races) == {"protocol", "cases"} and races["protocol"] == "fluxr-game-races-v1",
            "race document fields/version")
    require({case["id"] for case in races["cases"]} == RACE_IDS and
            len(races["cases"]) == len(RACE_IDS), "race coverage or uniqueness")
    for case in races["cases"]:
        require(set(case) == {"id", "operation", "interleaving", "linearization", "outcome", "logical_commit", "retry"},
                "race fields")
        require(type(case["logical_commit"]) is bool and all(
            isinstance(value, str) and value for key, value in case.items() if key != "logical_commit"),
            "race value types")
    negatives = load("rejections.json")
    require(set(negatives) == {"protocol", "cases"} and
            negatives["protocol"] == "fluxr-game-rejections-v1", "rejection fields/version")
    require(len({case["id"] for case in negatives["cases"]}) == len(negatives["cases"]), "rejection IDs")
    for case in negatives["cases"]:
        require(set(case) == {"id", "path", "replacement", "error"}, "rejection case fields")
        changed = deepcopy(scenario)
        target = changed
        for key in case["path"][:-1]:
            target = target[key]
        target[case["path"][-1]] = deepcopy(case["replacement"])
        try:
            check_scenario(changed, schema)
        except ValueError as error:
            require(case["error"] in str(error), f"{case['id']}: wrong failure: {error}")
        else:
            raise ValueError(f"negative fixture accepted: {case['id']}")
    try:
        json.loads('{"key":1,"key":2}', object_pairs_hook=unique_object)
    except ValueError:
        pass
    else:
        raise ValueError("duplicate JSON keys accepted")
    print(f"PASS: {count} exchanges, 2 isolated experiments, 1 CAS winner, "
          f"{len(races['cases'])} race decisions, {len(negatives['cases'])} rejection fixtures; "
          "contract model only, no runtime qualification")


if __name__ == "__main__":
    main()
