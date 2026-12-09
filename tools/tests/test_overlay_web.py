import http.client
import copy
import hashlib
import json
import socket
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch

from tools.overlay_web import OverlayServer, publish
from tools import overlay_protocol

FIXTURES = Path(__file__).resolve().parents[2] / "schemas/fixtures/development-overlay-v2"


def fixture(name):
    return json.loads((FIXTURES / (name + ".json")).read_text())


class OverlayBridgeTest(unittest.TestCase):
    def test_partial_serialization_preserves_previous_final_and_unrelated_pending(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "report-1.json"
            other = target.with_suffix(".pending")
            other.write_bytes(b"other writer")
            publish(target, {"note": "prior"})

            def partial(value, stream, **kwargs):
                stream.write("{")
                self.assertEqual(json.loads(target.read_bytes()), {"note": "prior"})
                raise OSError("injected partial write")

            with patch("tools.overlay_web.json.dump", side_effect=partial), self.assertRaises(OSError):
                publish(target, {"note": "next"})
            self.assertEqual(json.loads(target.read_bytes()), {"note": "prior"})
            publish(target, {"note": "next"})
            self.assertEqual(json.loads(target.read_bytes()), {"note": "next"})
            self.assertEqual(other.read_bytes(), b"other writer")
            self.assertEqual(set(target.parent.iterdir()), {target, other})

    def test_isolated_reports_rejected_preview_and_followup_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            with OverlayServer(folder, folder, {}, 0, False) as server:
                thread = threading.Thread(target=server.serve_forever)
                thread.start()
                try:
                    origin = f"http://127.0.0.1:{server.server_port}"

                    def request(method, path, body=None, site=origin):
                        conn = http.client.HTTPConnection("127.0.0.1", server.server_port, timeout=4)
                        try:
                            conn.request(method, "/__fluxr/" + path,
                                         None if body is None else json.dumps(body),
                                         headers={"Origin": site, "Content-Type": "application/json"})
                            response = conn.getresponse()
                            return response.status, response.read()
                        finally:
                            conn.close()

                    data = {"app": "/", "instructions": "timeline", "report": {
                        "schema": "fluxr-development-report-v1", "request": "Lower the bucket"}}
                    # Check rejection before body admission. Sending no body also
                    # avoids an unread-body WinSock reset obscuring the HTTP 403.
                    self.assertEqual(request("POST", "report", None, "http://elsewhere")[0], 403)
                    with patch.object(Path, "replace", side_effect=OSError("report rename")):
                        self.assertEqual(request("POST", "report", data)[0], 500)
                    self.assertFalse(server.sessions)
                    self.assertEqual(list(folder.iterdir()), [])
                    session = json.loads(request("POST", "report", data)[1])["session"]
                    other = json.loads(request("POST", "report", data)[1])["session"]
                    target = folder / session
                    retry = {**data, "session": session}
                    with patch("tools.overlay_web.json.dump", side_effect=OSError("report write")):
                        self.assertEqual(request("POST", "report", retry)[0], 500)
                    self.assertEqual(request("POST", "report", retry)[0], 200)
                    self.assertEqual(server.sessions[session]["reports"], 2)
                    report = json.loads((target / "report-1.json").read_text())
                    self.assertEqual(report["app_root"], str(folder.resolve()))
                    self.assertEqual(report["preview"]["directory"], str(target))
                    self.assertEqual(report["preview"]["guarantee"], "legacy_unpinned")
                    (target / "preview-1.fluxr").write_bytes(b"\xff")
                    self.assertEqual(request("GET", session + "/preview")[0], 204)
                    self.assertFalse(json.loads((target / "receipt-1.json").read_text())["accepted"])
                    (target / "preview-2.fluxr").write_text("next", encoding="utf-8")
                    self.assertEqual(request("GET", other + "/preview")[0], 204)
                    self.assertEqual(json.loads(request("GET", session + "/preview")[1]),
                                     {"attempt": 2, "source": "next"})
                    receipt = {"attempt": 2, "accepted": True}
                    with patch.object(Path, "replace", side_effect=OSError("receipt rename")):
                        self.assertEqual(request("POST", session + "/receipt", receipt)[0], 500)
                    self.assertEqual(json.loads(request("GET", session + "/preview")[1])["attempt"], 2)
                    for _ in range(2):
                        self.assertEqual(request("POST", session + "/receipt", receipt)[0], 204)
                    self.assertEqual(json.loads((target / "receipt-2.json").read_text())["next_file"], "preview-3.fluxr")
                    (target / "preview-3.fluxr").write_text("third", encoding="utf-8")
                    self.assertEqual(json.loads(request("GET", session + "/preview")[1])["source"], "third")
                    self.assertEqual(list(target.glob("*.pending")), [])
                finally:
                    server.shutdown()
                    thread.join(4)


class OverlayV2Test(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="fluxr-browser-v2-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.server = OverlayServer(self.root, self.root, {}, 0, False)
        thread = threading.Thread(target=self.server.serve_forever)
        thread.start()
        def finish():
            self.server.shutdown()
            thread.join(4)
            self.server.server_close()
            self.assertFalse(thread.is_alive())
        self.addCleanup(finish)
        self.origin = f"http://127.0.0.1:{self.server.server_port}"

    def request(self, method, route, body=None, *, origin=None, headers=None, raw=None):
        conn = http.client.HTTPConnection("127.0.0.1", self.server.server_port, timeout=4)
        try:
            payload = raw if raw is not None else (None if body is None else json.dumps(body).encode())
            conn.request(method, "/__fluxr/" + route, payload,
                         headers={"Origin": origin or self.origin, "Content-Type": "application/json", **(headers or {})})
            response = conn.getresponse()
            return response.status, response.read()
        finally:
            conn.close()

    def open(self):
        caps = fixture("capabilities")
        caps.update(host="browser-scene-editor", payload_formats=["scene_source"], cancellation=False)
        status, data = self.request("POST", "v2/session", caps)
        self.assertEqual(status, 200, data)
        return json.loads(data)

    def report(self, info, n=1):
        value = fixture("report")
        value.update(session=info["session"], report=n, host="browser-scene-editor", module=None, state_revision=None,
                     presentation="scene-1-frame-3")
        value["annotation"]["capture"] = {"clock": 123, "frame": 3, "viewport": {"width": 800, "height": 600}}
        return value

    def candidate(self, info, report=1):
        value = fixture("request-scene-source")
        value.update(session=info["session"], report=report, attempt=info["attempt"], candidate=info["candidate"])
        return value

    def receipt(self, request):
        value = fixture("inspection-warning")
        value.update(**{key: request[key] for key in ("session", "report", "attempt", "candidate", "payload_sha256")})
        return value

    def test_idle_socket_and_blocked_publication_allow_an_unrelated_session_to_progress(self):
        ready = threading.Event()
        dispatch = self.server.process_request_thread

        def admitted(connection, addr):
            ready.set()
            dispatch(connection, addr)

        with patch.object(self.server, "process_request_thread", admitted):
            idle = socket.create_connection(("127.0.0.1", self.server.server_port), timeout=2)
            self.addCleanup(idle.close)
            self.assertTrue(ready.wait(2))
        with ThreadPoolExecutor(max_workers=2) as pool:
            self.assertEqual(pool.submit(self.request, "GET", "config").result(2)[0], 200)
            first, second = self.open(), self.open()
            blocked, release = threading.Event(), threading.Event()

            def held_publish(path, value):
                if path.parent.name == first["session"] and path.name == "report-1.json":
                    blocked.set()
                    if not release.wait(3):
                        raise RuntimeError("Publication gate timed out")
                    raise OSError("One-shot rename failure")
                return publish(path, value)

            with patch.object(self.server.v2, "publish", held_publish):
                failing = pool.submit(self.request, "POST", "v2/" + first["session"] + "/report", self.report(first))
                try:
                    self.assertTrue(blocked.wait(2))
                    healthy = pool.submit(self.request, "POST", "v2/" + second["session"] + "/report", self.report(second))
                    self.assertEqual(healthy.result(2)[0], 200)
                finally:
                    release.set()
                self.assertEqual(failing.result(2)[0], 500)
        self.assertEqual(self.request("POST", "v2/" + first["session"] + "/report", self.report(first))[0], 200)

    def test_simultaneous_reports_polls_and_receipts_advance_once(self):
        data = {"app":"test", "instructions":"source", "report":{"schema":"fluxr-development-report-v1"}}
        name = json.loads(self.request("POST","report",data)[1])["session"]
        with ThreadPoolExecutor(max_workers=4) as pool:
            reports = [pool.submit(self.request, "POST", "report", {**data, "session":name}) for _ in range(4)]
            self.assertEqual([r.result(3)[0] for r in reports], [200] * 4)
            self.assertEqual(sorted(p.name for p in (self.root/name).glob("report-*.json")), [f"report-{n}.json" for n in range(1,6)])
            (self.root/name/"preview-1.fluxr").write_bytes(b"\xff")
            polls = [pool.submit(self.request,"GET",name+"/preview") for _ in range(4)]
            self.assertEqual([r.result(3)[0] for r in polls], [204] * 4)
            self.assertEqual(self.server.sessions[name]["attempt"], 2)
            self.assertEqual(self.request("POST",name+"/receipt",{"attempt":1,"accepted":True})[0],409)
            info = self.open()
            root = "v2/" + info["session"] + "/"
            self.assertEqual(self.request("POST",root+"report",self.report(info))[0],200)
            request = self.candidate(info)
            self.assertEqual(self.request("POST",root+"preview",request)[0],200)
            replies = [pool.submit(self.request,"POST",root+"receipt",self.receipt(request)) for _ in range(4)]
            decoded = [json.loads(r.result(3)[1]) for r in replies]
            self.assertEqual(sum(r["receipt"]["duplicate"] for r in decoded),3)
            self.assertTrue(all(r["attempt"] == 2 for r in decoded))

    def test_close_releases_capacity_after_final_ack_and_retains_files(self):
        info = self.open()
        name = info["session"]
        root = "v2/" + name + "/"
        self.assertEqual(self.request("POST",root+"report",self.report(info))[0],200)
        request = self.candidate(info)
        self.assertEqual(self.request("POST",root+"preview",request)[0],200)
        self.assertEqual(self.request("POST",root+"close",{})[0],409)
        self.assertEqual(self.request("POST",root+"receipt",self.receipt(request))[0],200)
        self.assertEqual(self.request("POST",root+"close",{})[0],200)
        self.assertEqual(self.request("GET",root+"activity")[0],410)
        self.assertNotIn(name,self.server.v2.sessions)
        self.assertTrue((self.root/name/"receipt-1.json").is_file())
        data = {"app":"test", "instructions":"source", "report":{"schema":"fluxr-development-report-v1"}}
        legacy = json.loads(self.request("POST","report",data)[1])["session"]
        self.assertEqual(self.request("POST",legacy+"/close",{})[0],200)
        self.assertNotIn(legacy,self.server.sessions)

    def test_handler_capacity_and_shutdown_drain(self):
        # Admission notification comes from the actual server dispatch.
        import queue
        admitted = queue.Queue()
        dispatch = self.server.process_request_thread
        def observed(connection, addr):
            admitted.put(True)
            dispatch(connection, addr)
        sockets = []
        try:
            with patch.object(self.server, "process_request_thread", observed):
                for _ in range(self.server.MAX_HANDLERS):
                    sockets.append(socket.create_connection(("127.0.0.1",self.server.server_port),timeout=2))
                    admitted.get(timeout=2)
                self.assertEqual(self.server.active_handlers,self.server.MAX_HANDLERS)
                with socket.create_connection(("127.0.0.1",self.server.server_port),timeout=2) as rejected:
                    self.assertEqual(rejected.recv(1),b"")
                self.server.shutdown()
                self.server.server_close()
                self.assertEqual(self.server.active_handlers,0)
        finally:
            for connection in sockets:
                connection.close()
        self.assertEqual(list(self.root.iterdir()),[])

    def test_shared_contract_fixtures_and_semantic_bounds(self):
        for file in FIXTURES.glob("*.json"):
            with self.subTest(valid=file.name):
                self.assertEqual(overlay_protocol.decode(file.read_bytes()), json.loads(file.read_bytes()))
        for file in (FIXTURES / "invalid").glob("*.json"):
            with self.subTest(invalid=file.name), self.assertRaises((ValueError, OverflowError)):
                overlay_protocol.decode(file.read_bytes())
        cases = []
        value = fixture("request-scene-source"); value["attempt"] = True; cases.append(value)
        value = fixture("capabilities"); value["versions"] = [True, 2]; cases.append(value)
        value = fixture("capabilities"); value["cancellation"] = 1; cases.append(value)
        value = fixture("request-scene-source"); value["session"] = "é" * 256; cases.append(value)
        value = fixture("request-scene-source"); value["payload_sha256"] = "0" * 64; cases.append(value)
        value = fixture("request-scene-source"); value["payload"] = "x" * (1024 * 1024 + 1); cases.append(value)
        value = fixture("report"); value["annotation"]["area"]["width"] = 1e-50; cases.append(value)
        value = fixture("report"); value["annotation"]["area"]["x"] = 1e40; cases.append(value)
        value = fixture("report"); value["annotation"]["metadata"] = "x" * overlay_protocol.MAX_WIRE; cases.append(value)
        for index, value in enumerate(cases):
            with self.subTest(index=index), self.assertRaises((ValueError, OverflowError)):
                overlay_protocol.validate(value)
        with self.assertRaises(ValueError):
            overlay_protocol.decode(b'{"schema":"x","schema":"y"}')

    def test_report_and_receipt_publication_recover_and_duplicate_acknowledgements_are_idempotent(self):
        info = self.open(); name = info["session"]
        report = self.report(info)
        with patch("tools.overlay_web_v2.V2Bridge.report", wraps=self.server.v2.report) as observed:
            with patch.object(Path, "replace", side_effect=OSError("injected report rename")):
                self.assertEqual(self.request("POST", f"v2/{name}/report", report)[0], 500)
            self.assertEqual(self.server.v2.sessions[name]["next_report"], 1)
            self.assertEqual(self.request("POST", f"v2/{name}/report", report)[0], 200)
            self.assertEqual(self.request("POST", f"v2/{name}/report", report)[0], 200)
            self.assertEqual(observed.call_count, 3)
        saved = overlay_protocol.decode((self.root / name / "report-1.json").read_bytes())
        self.assertEqual(saved["code"], report["code"])
        self.assertEqual(saved["presentation"], "scene-1-frame-3")
        self.assertEqual(saved["annotation"]["preview"]["next_file"], "preview-1.json")
        self.assertEqual(saved["annotation"]["preview"]["format"], "fluxr-development-request-v2 JSON envelope")
        request = self.candidate(info)
        (self.root / name / "preview-1.json").write_bytes(json.dumps(request).encode())
        status, data = self.request("GET", f"v2/{name}/preview")
        self.assertEqual(status, 200, data)
        self.assertEqual(json.loads(data), request)
        receipt = self.receipt(request)
        with patch.object(Path, "replace", side_effect=OSError("injected receipt rename")):
            self.assertEqual(self.request("POST", f"v2/{name}/receipt", receipt)[0], 500)
        self.assertEqual(self.server.v2.sessions[name]["attempt"], 1)
        self.assertEqual(self.request("POST", f"v2/{name}/receipt", receipt)[0], 200)
        with patch("tools.overlay_web_v2.V2Bridge.receipt", wraps=self.server.v2.receipt):
            status, data = self.request("POST", f"v2/{name}/receipt", receipt)
        self.assertEqual(status, 200)
        self.assertTrue(json.loads(data)["receipt"]["duplicate"])
        self.assertEqual(self.server.v2.sessions[name]["attempt"], 2)
        saved_receipt = overlay_protocol.decode((self.root / name / "receipt-1.json").read_bytes())
        self.assertTrue(saved_receipt["accepted"])
        self.assertEqual(saved_receipt["phase"], "activated")
        self.assertEqual(saved_receipt["warnings"][0]["code"], "observation")
        status, data = self.request("POST", f"v2/{name}/preview", request)
        self.assertEqual(status, 200)
        self.assertTrue(json.loads(data)["receipt"]["duplicate"])
        self.assertEqual(list((self.root / name).glob("*.pending")), [])

    def test_conflicts_origin_malformed_size_and_restart_do_not_rebind_sessions(self):
        info = self.open(); other = self.open(); name = info["session"]
        report = self.report(info)
        self.assertEqual(self.request("POST", f"v2/{name}/report", report)[0], 200)
        request = self.candidate(info)
        self.assertEqual(self.request("POST", f"v2/{other['session']}/preview", request)[0], 409)
        # Header-only rejection must return a real 403 without waiting for or
        # draining an untrusted body; the production Origin check remains first.
        self.assertEqual(self.request("POST", f"v2/{name}/preview", origin="http://elsewhere")[0], 403)
        self.assertIsNone(self.server.v2.sessions[name]["pending"])
        malformed = copy.deepcopy(request); malformed["attempt"] = True
        self.assertEqual(self.request("POST", f"v2/{name}/preview", malformed)[0], 400)
        self.assertEqual(self.request("POST", f"v2/{name}/preview", raw=b"", headers={"Content-Length": str(overlay_protocol.MAX_WIRE + 1)})[0], 400)
        self.assertEqual(self.request("POST", f"v2/{name}/preview", request)[0], 200)
        changed = copy.deepcopy(request); changed["payload"] += "\n"; changed["payload_sha256"] = hashlib.sha256(changed["payload"].encode()).hexdigest()
        self.assertEqual(self.request("POST", f"v2/{name}/preview", changed)[0], 409)
        self.assertEqual(self.request("POST", f"v2/{name}/report", self.report(info, 2))[0], 200)
        changed = copy.deepcopy(request); changed["report"] = 2
        self.assertEqual(self.request("POST", f"v2/{name}/preview", changed)[0], 409)
        self.assertIsNone(self.server.v2.sessions[other["session"]]["pending"])
        self.assertEqual(self.request("GET", "v2/../../config")[0], 404)
        self.assertEqual(self.request("GET", f"v2/{name}/activity", headers={"Host": "elsewhere"})[0], 403)
        self.server.v2.sessions.clear()  # A restarted process retains no live browser authority.
        self.assertEqual(self.request("GET", f"v2/{name}/preview")[0], 410)
        self.assertEqual(self.request("POST", f"v2/{name}/receipt", self.receipt(request))[0], 410)
        self.assertEqual(self.request("POST", f"v2/{name}/report", report)[0], 410)
        self.assertEqual(self.server.v2.sessions, {})
        self.assertTrue((self.root / name / "report-1.json").is_file())

    def test_invalid_file_is_repairable_and_capacity_refuses_before_new_admission(self):
        info = self.open(); name = info["session"]
        self.request("POST", f"v2/{name}/report", self.report(info))
        file = self.root / name / "preview-1.json"
        file.write_bytes(b"\xff")
        self.assertEqual(self.request("GET", f"v2/{name}/preview")[0], 400)
        self.assertEqual(self.server.v2.sessions[name]["attempt"], 1)
        self.assertIsNone(self.server.v2.sessions[name]["pending"])
        file.write_text(json.dumps(self.candidate(info)))
        self.assertEqual(self.request("GET", f"v2/{name}/preview")[0], 200)
        session = self.server.v2.sessions[name]
        session["completed"] = {n: (None, None) for n in range(2, 66)}
        self.assertEqual(self.request("POST", f"v2/{name}/preview", self.candidate(info))[0], 409)
        self.assertEqual(session["attempt"], 1)
        self.assertEqual(self.request("GET", "session-v2.js")[0], 200)
