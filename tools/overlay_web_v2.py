"""Serialized v2 browser bridge state; checked activation remains in the app."""
import copy
import hashlib
import json
from pathlib import Path
import secrets

try:
    from . import overlay_protocol as protocol
    from .overlay_sessions import Sessions, locked_session
except ImportError:  # Existing python tools/overlay_web.py invocation.
    import overlay_protocol as protocol
    from overlay_sessions import Sessions, locked_session


def fingerprint(value):
    canonical = json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False, allow_nan=False)
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()


class BridgeError(ValueError):
    def __init__(self, status, code, message):
        self.status, self.code = status, code
        super().__init__(message)


class V2Bridge:
    def __init__(self, root, web, publish):
        self.root, self.web, self.publish = root, web, publish
        self.registry = Sessions(protocol.RETAIN)
        self.sessions = self.registry.items

    def session(self, name):
        state = self.registry.get(name)
        if state is None:
            raise BridgeError(410, "expired", "Browser session expired; explicitly reconnect before creating a new report")
        return state

    def open(self, capabilities):
        protocol.validate(capabilities, "capabilities")
        name = "session-" + secrets.token_hex(16)
        directory = self.root / name
        session = {"capabilities": copy.deepcopy(capabilities), "next_report": 1,
                   "attempt": 1, "candidate": "candidate-" + secrets.token_hex(16),
                   "reports": {}, "completed": {}, "pending": None}
        try:
            with self.registry.creating(name, session):
                directory.mkdir(parents=True)
                try:
                    self.publish(directory / "capabilities.json", capabilities)
                except Exception:
                    try:
                        directory.rmdir()
                    except OSError:
                        pass
                    raise
        except ValueError as error:
            raise BridgeError(409, "resource_limit", str(error)) from error
        return self.activity(name)

    @locked_session
    def close(self, name):
        state = self.session(name)
        if state["pending"] is not None:
            raise BridgeError(409, "conflict", "Deliver the pending outcome before closing the session")
        self.registry.remove(name, state)
        return {"session": name, "closed": True}

    @locked_session
    def activity(self, name):
        session = self.session(name)
        return {"session": name, "protocol": 2, "guarantee": "revision_pinned",
                "report": session["next_report"], "attempt": session["attempt"],
                "candidate": session["candidate"], "pending": session["pending"] is not None,
                "reports": len(session["reports"]), "receipts": len(session["completed"])}

    @locked_session
    def report(self, name, report):
        session = self.session(name)
        protocol.validate(report, "report")
        if report["session"] != name or report["host"] != session["capabilities"]["host"]:
            raise BridgeError(409, "conflict", "Report does not belong to this browser host/session")
        n = report["report"]
        if n in session["reports"]:
            if fingerprint(report) != session["reports"][n]["fingerprint"]:
                raise BridgeError(409, "conflict", "Report identity is already bound to another capture")
            return self.activity(name)
        if n != session["next_report"]:
            raise BridgeError(410 if n < session["next_report"] else 409, "expired" if n < session["next_report"] else "conflict", "Report is not the next live report")
        if n >= protocol.MAX_COUNTER or len(session["reports"]) >= protocol.RETAIN:
            raise BridgeError(409, "resource_limit", "Report capacity reached; explicitly start another session")
        value = copy.deepcopy(report)
        value["annotation"]["preview"] = {
            "directory": str(self.root / name), "next_file": f"preview-{session['attempt']}.json",
            "format": "fluxr-development-request-v2 JSON envelope", "guarantee": "revision_pinned",
            "attempt": session["attempt"], "candidate": session["candidate"],
            "payload_formats": session["capabilities"]["payload_formats"],
            "delivery": "Write a complete v2 request to a temporary file then rename to next_file. Read receipt-N.json; use activity for the next attempt and candidate."}
        value["annotation"]["app_root"] = str(self.web)
        protocol.validate(value, "report")
        self.publish(self.root / name / f"report-{n}.json", value)
        retained = {key: copy.deepcopy(report[key]) for key in ("session", "report", "module", "code", "state_revision")}
        retained["fingerprint"] = fingerprint(report)
        session["reports"][n] = retained
        session["next_report"] = n + 1
        return self.activity(name)

    @locked_session
    def admit(self, name, request):
        session = self.session(name)
        protocol.validate(request, "request")
        if request["session"] != name:
            raise BridgeError(409, "conflict", "Request belongs to another session")
        attempt = request["attempt"]
        if attempt in session["completed"]:
            prior, receipt = session["completed"][attempt]
            if prior != fingerprint(request):
                raise BridgeError(409, "conflict", "Session attempt is already bound to another request")
            return {"receipt": {**copy.deepcopy(receipt), "duplicate": True}}
        if attempt != session["attempt"]:
            raise BridgeError(410 if attempt < session["attempt"] else 409,
                              "expired" if attempt < session["attempt"] else "conflict", "Attempt is not live")
        if attempt >= protocol.MAX_COUNTER or len(session["completed"]) >= protocol.RETAIN:
            raise BridgeError(409, "resource_limit", "Receipt capacity reached; explicitly start another session")
        report = session["reports"].get(request["report"])
        if report is None:
            raise BridgeError(410, "expired", "Report is not retained")
        if request["candidate"] != session["candidate"] or request["module"] != report["module"]:
            raise BridgeError(409, "conflict", "Candidate/module does not match the host-issued report delivery identity")
        mismatch = protocol.check_base(request, report, report)
        if mismatch:
            raise BridgeError(409, mismatch["code"], mismatch["message"])
        if request["payload_format"] not in session["capabilities"]["payload_formats"]:
            raise BridgeError(400, "unsupported", "Host does not support this payload format")
        state = request["state"]
        if state["policy"] == "exact_state":
            if not session["capabilities"]["state_observation"] or report["state_revision"] is None:
                raise BridgeError(400, "unsupported", "Host did not capture an exact state revision")
            if state["state_revision"] != report["state_revision"]:
                raise BridgeError(409, "stale_state", "Request does not echo the report-time state revision")
        if session["pending"] is not None and session["pending"] != request:
            raise BridgeError(409, "conflict", "Session attempt already has a different pending request")
        session["pending"] = copy.deepcopy(request)
        return {"request": copy.deepcopy(request)}

    @locked_session
    def preview(self, name):
        session = self.session(name)
        if session["pending"] is not None:
            return copy.deepcopy(session["pending"])
        file = self.root / name / f"preview-{session['attempt']}.json"
        try:
            with file.open("rb") as stream:
                data = stream.read(protocol.MAX_WIRE + 1)
        except FileNotFoundError:
            return None
        return self.admit(name, protocol.decode(data))["request"]

    @locked_session
    def receipt(self, name, receipt):
        session = self.session(name)
        protocol.validate(receipt, "receipt")
        attempt = receipt["attempt"]
        if receipt["session"] != name:
            raise BridgeError(409, "conflict", "Receipt belongs to another session")
        if attempt in session["completed"]:
            _, original = session["completed"][attempt]
            if receipt != original:
                raise BridgeError(409, "conflict", "Receipt conflicts with the retained outcome")
            return {"receipt": {**copy.deepcopy(original), "duplicate": True}, **self.activity(name)}
        request = session["pending"]
        if request is None or any(receipt[key] != request[key] for key in
                                  ("session", "report", "attempt", "candidate", "payload_sha256")):
            raise BridgeError(409, "conflict", "Receipt does not identify the pending request")
        if receipt["duplicate"] or receipt["phase"] == "prepared":
            raise BridgeError(400, "invalid_request", "Expected a final client outcome, not a prepared/duplicate receipt")
        self.publish(self.root / name / f"receipt-{attempt}.json", receipt)
        session["completed"][attempt] = (fingerprint(request), copy.deepcopy(receipt))
        session["pending"] = None
        session["attempt"] += 1
        session["candidate"] = "candidate-" + secrets.token_hex(16)
        return {"receipt": copy.deepcopy(receipt), **self.activity(name)}
