import http.client
import json
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch

from tools.overlay_web import OverlayServer, publish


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
                    self.assertEqual(request("POST", "report", data, "http://elsewhere")[0], 403)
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
