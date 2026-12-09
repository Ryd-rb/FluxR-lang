"""Arena playtest support over the qualified upstream authoring client.

No gameplay, provider, scheduler, compiler or source parser lives here. Authors
use their own persistent authenticated sessions; this driver is fixture tooling,
never evidence that real authors executed. Logs contain actions/responses, not
credential-bearing transport envelopes. Every ledger is created exclusively.
"""
from __future__ import annotations

import importlib.util
import json
import math
from pathlib import Path
import struct
import time


def load_client(path):
    """Use the final qualified FLX-020 client; do not copy its adapter."""
    path = Path(path).resolve(strict=True)
    spec = importlib.util.spec_from_file_location("qualified_authoring_client", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def snapshot(x=0.0, z=0.0, turn=0.0, action=0.0):
    values = (x, z, turn, action)
    if not all(math.isfinite(v) and -1 <= v <= 1 for v in values):
        raise ValueError("four finite normalized arena input channels required")
    return dict(axes=[struct.unpack("<I", struct.pack("<f", v))[0] for v in values],
                held=0, pressed=0, released=0, pointer=[0, 0], motion=[0, 0],
                actions={}, events=[])


def decode(value):
    """Read the released structured Value JSON, preserving unknown shapes."""
    if not isinstance(value, dict) or len(value) != 1:
        raise ValueError("expected one structured Value tag")
    tag, content = next(iter(value.items()))
    if tag in ("i64", "u64", "bool"):
        return content
    if tag == "f32":
        return struct.unpack("<f", struct.pack("<I", content))[0]
    if tag in ("record", "list"):
        return [decode(v) for v in content]
    raise ValueError(f"unsupported observation Value tag: {tag}")


class Rejected(RuntimeError):
    def __init__(self, response):
        self.response = response
        super().__init__(str(response.get("error")))


class StepFailed(AssertionError):
    def __init__(self, result):
        self.result = result
        super().__init__(f"gameplay step failed or only partly committed: {result}")


class Episode:
    """One actual client connection and an append-only request/result ledger."""
    def __init__(self, client, ledger, label):
        self.client = client
        self.output = Path(ledger).open("x", encoding="utf-8")
        self.origin = time.monotonic_ns()
        self.record("episode_start", label=label, client=client.client_id,
                    execution="scripted fixture, not a real author episode")

    def record(self, kind, **data):
        self.output.write(json.dumps(dict(kind=kind, elapsed_ns=time.monotonic_ns()-self.origin,
                                         **data), allow_nan=False) + "\n")
        self.output.flush()

    def request(self, route, operation, expected_error=None):
        # Operation/action is safe to retain. The upstream client adds private
        # credentials only inside send(); never retain its outer wire envelope.
        start = time.monotonic_ns()
        self.record("request", route=route, operation=operation)
        try:
            response = getattr(self.client, route)(operation)
        except Exception as error:
            # Do not log exception text from an external transport: it could
            # contain a credential-bearing envelope. The mutation is unknown.
            self.record("transport_failure", route=route, error_type=type(error).__name__,
                        outcome="unknown; no automatic retry")
            raise
        self.record("response", route=route, response=response,
                    latency_ns=time.monotonic_ns()-start)
        if expected_error is not None:
            actual = (response.get("error") or {}).get("code")
            if response.get("outcome") != "error" or actual != expected_error:
                raise AssertionError(f"expected rejection {expected_error}, got {response}")
            return response
        if response.get("outcome") != "ok":
            raise Rejected(response)
        return response["result"]

    def tools(self, op, **args):
        return self.request("tools", dict(op=op, **args))

    def authoring(self, op, **args):
        return self.request("authoring", dict(op=op, **args))

    def observe(self, world):
        return self.tools("observe", world=world)["world"]

    def inspect(self, world, kind="state", path=()):
        """Read all pages from one exact pin; never merge different worlds."""
        items, offset = [], 0
        while True:
            page = self.tools("inspect", expected=world,
                              query=dict(kind=kind, path=list(path), offset=offset, limit=64))
            if page["world"] != world:
                raise AssertionError("inspection returned a different committed pin")
            items.extend(page["items"])
            if not page["truncated"]:
                return items
            if page["next_offset"] <= offset:
                raise AssertionError("inspection did not advance its bounded cursor")
            offset = page["next_offset"]

    def settle(self, ticket, timeout=30):
        """Keep exact failed/partial progress. Never retry an unknown mutation."""
        deadline = time.monotonic() + timeout
        while True:
            result = self.tools("poll", ticket=ticket)
            if result["status"] in {"completed", "failed", "cancelled", "latediscarded"}:
                self.tools("release", ticket=ticket)
                return result
            if result["status"] not in {"pending", "cancelrequested", "completionunknown"}:
                raise AssertionError(f"unknown ticket status: {result['status']}")
            if time.monotonic() >= deadline:
                self.record("deadline", ticket=ticket, last_observation=result)
                # Cancellation is explicit; caller must settle its acknowledgement
                # and physical retirement before destroying the world.
                self.tools("cancel", ticket=ticket)
                raise TimeoutError("ticket deadline; cancellation requested, settlement still required")
            time.sleep(0.01)

    def advance(self, world, ticks, **channels):
        if not 1 <= ticks <= 128:
            raise ValueError("bounded 1..128 tick batch required")
        assigned = self.tools("input", expected=world, tick=str(int(world["tick"])+1),
                              input=snapshot(**channels))["world"]
        submitted = self.tools("step", expected=assigned, ticks=ticks)
        result = self.settle(submitted["ticket"])
        if (result["status"] != "completed" or result["fault"] is not None
                or result["completed_ticks"] != ticks):
            raise StepFailed(result)
        return result["world"], result

    def check(self, name, condition, **observations):
        self.record("predicate", name=name, passed=bool(condition), observations=observations)
        if not condition:
            raise AssertionError(name)

    def close(self):
        self.record("episode_end")
        self.output.close()
