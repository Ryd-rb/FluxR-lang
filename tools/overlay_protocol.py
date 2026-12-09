"""Boundary validation for the shared development v2 schema (no dependencies).

The small evaluator supports the keywords used by the committed T12 schema;
UTF-8, payload hashes and legacy geometry semantics are checked explicitly.
It is not a general JSON Schema implementation or publication authority.
"""
import hashlib
import json
import math
from pathlib import Path
import re
import struct

MAX_WIRE = 8 * 1024 * 1024
MAX_COUNTER = (1 << 53) - 1
RETAIN = 64
SCHEMA = json.loads((Path(__file__).resolve().parents[1] / "schemas/development-overlay-v2.json").read_text())


def encoded(value):
    data = json.dumps(value, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode("utf-8")
    if len(data) > MAX_WIRE:
        raise ValueError("Development message exceeds wire limit")
    return data


def _pairs(items):
    result = {}
    for key, value in items:
        if key in result:
            raise ValueError("Duplicate JSON member")
        result[key] = value
    return result


def decode(data):
    if len(data) > MAX_WIRE:
        raise ValueError("Development message exceeds wire limit")
    def constant(_):
        raise ValueError("Nonfinite JSON number")
    value = json.loads(data, object_pairs_hook=_pairs, parse_constant=constant)
    validate(value)
    return value


def _matches(value, schema):
    try:
        _check(value, schema)
        return True
    except (ValueError, UnicodeError, OverflowError):
        return False


def _same(a, b):
    if type(a) is not type(b):
        return False
    if isinstance(a, list):
        return len(a) == len(b) and all(_same(x, y) for x, y in zip(a, b))
    if isinstance(a, dict):
        return a.keys() == b.keys() and all(_same(a[key], b[key]) for key in a)
    return a == b


def _check(value, schema):
    if "$ref" in schema:
        _check(value, SCHEMA["$defs"][schema["$ref"].split("/")[-1]])
    for key in ("oneOf", "anyOf"):
        if key in schema:
            matches = sum(_matches(value, choice) for choice in schema[key])
            if not matches or (key == "oneOf" and matches != 1):
                raise ValueError("Invalid development v2 variant")
    if "const" in schema and not _same(value, schema["const"]):
        raise ValueError("Invalid development constant")
    if "enum" in schema and not any(_same(value, choice) for choice in schema["enum"]):
        raise ValueError("Invalid development enum")
    expected = schema.get("type")
    types = {"object": dict, "array": list, "string": str, "integer": int, "boolean": bool, "null": type(None)}
    if expected == "number":
        if type(value) not in (int, float) or not math.isfinite(value):
            raise ValueError("Expected finite number")
    elif expected and type(value) is not types[expected]:
        raise ValueError("Invalid development field type")
    if type(value) is dict:
        properties = schema.get("properties", {})
        if not set(schema.get("required", ())) <= value.keys():
            raise ValueError("Missing required development field")
        if schema.get("additionalProperties") is False and not value.keys() <= properties.keys():
            raise ValueError("Unknown development field")
        for key in value.keys() & properties.keys():
            _check(value[key], properties[key])
    if type(value) is list:
        if len(value) > schema.get("maxItems", MAX_WIRE):
            raise ValueError("Development collection exceeds limit")
        if schema.get("uniqueItems") and any(value[index] in value[:index] for index in range(len(value))):
            raise ValueError("Duplicate development collection item")
        for item in value:
            if "items" in schema:
                _check(item, schema["items"])
    if type(value) is str:
        if not schema.get("minLength", 0) <= len(value) <= schema.get("maxLength", MAX_WIRE):
            raise ValueError("Development string exceeds bound or is empty")
        if len(value.encode("utf-8")) > schema.get("x-max-utf8-bytes", MAX_WIRE):
            raise ValueError("Development UTF-8 string exceeds bound")
        if "pattern" in schema and not re.fullmatch(schema["pattern"], value):
            raise ValueError("Invalid development string format")
    if type(value) in (int, float):
        if value < schema.get("minimum", -math.inf) or value > schema.get("maximum", math.inf):
            raise ValueError("Development number exceeds bound")
        if "exclusiveMinimum" in schema and value <= schema["exclusiveMinimum"]:
            raise ValueError("Development number must be positive")
    for constraint in schema.get("allOf", ()):
        _check(value, constraint)
    if "if" in schema:
        _check(value, schema.get("then" if _matches(value, schema["if"]) else "else", {}))


def _region(value):
    def f32(number):
        return struct.unpack("f", struct.pack("f", number))[0]
    values = {key: f32(value[key]) for key in ("x", "y", "width", "height")}
    if values["width"] <= 0 or values["height"] <= 0 or not all(math.isfinite(n) for n in values.values()) or not all(
        math.isfinite(f32(values[axis] + values[size])) for axis, size in (("x", "width"), ("y", "height"))
    ):
        raise ValueError("Nonfinite development bounds")


def validate(value, kind=None):
    encoded(value)
    _check(value, SCHEMA)
    if kind and value["schema"] != "fluxr-development-" + kind + "-v2":
        raise ValueError("Unexpected development message type")
    if value["schema"] == "fluxr-development-request-v2":
        if value["payload_sha256"] != hashlib.sha256(value["payload"].encode()).hexdigest():
            raise ValueError("Payload digest does not match exact UTF-8 bytes")
    if value["schema"] == "fluxr-development-report-v2":
        annotation = value["annotation"]
        # Python strip also includes four C0 separators that Rust does not trim.
        white_space = "\t\n\v\f\r \x85\xa0\u1680\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200a\u2028\u2029\u202f\u205f\u3000"
        if not annotation["request"].strip(white_space):
            raise ValueError("Empty development note")
        _region(annotation["area"])
        for component in annotation["components"]:
            _region(component["bounds"])
        if any(not event["id"] for event in annotation["events"]):
            raise ValueError("Empty development event identity")
    return value


def check_base(request, report, live):
    """The T12 comparison, advisory on the bridge; live admission belongs to the app."""
    if any(request[key] != report[key] for key in ("session", "report", "module")):
        return {"code": "conflict", "message": "Request does not identify the retained report and module"}
    if request["expected_code"] != report["code"] or request["expected_code"] != live["code"]:
        return {"code": "stale_code", "message": "Report code revision is no longer current"}
    state = request["state"]
    if state["policy"] == "exact_state":
        if report["state_revision"] is None:
            return {"code": "unsupported", "message": "Host has no exact state revision for this report"}
        if state["state_revision"] != report["state_revision"] or state["state_revision"] != live["state_revision"]:
            return {"code": "stale_state", "message": "Report state revision is no longer current"}
    return None
