import http.client
import json
from pathlib import Path
import tempfile
import threading
import unittest

from tools.overlay_web import OverlayServer


class OverlayBridgeTest(unittest.TestCase):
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
                    session = json.loads(request("POST", "report", data)[1])["session"]
                    other = json.loads(request("POST", "report", data)[1])["session"]
                    target = folder / session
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
                    for _ in range(2):
                        self.assertEqual(request("POST", session + "/receipt", receipt)[0], 204)
                    self.assertEqual(json.loads((target / "receipt-2.json").read_text())["next_file"], "preview-3.fluxr")
                finally:
                    server.shutdown()
                    thread.join(4)
