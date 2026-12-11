"""Exercise the running host through MCP and the same HTTP contracts used by the UI."""
import concurrent.futures
import http.client
import json
from pathlib import Path
import re
import subprocess
import sys
import unittest

BINARY = Path(sys.argv.pop(1)).resolve()
ROOT = Path(__file__).resolve().parents[2]
TEMPLATE = '''fluxr 1
pub render 1 ctx uint uint ret call ui_button 3 call ui_get 2 ctx call ui_str 1 utf8 "id" call ui_str 1 utf8 "Ready" call ui_str 1 utf8 "mark"
pub event 1 ctx uint uint ret call ui_result 2 call ui_null 0 call ui_append 2 call ui_array 0 call ui_text_edit 2 call ui_get 2 ctx call ui_str 1 utf8 "id" call ui_str 1 utf8 "Received"
'''


class LiveTransport(unittest.TestCase):
    def setUp(self):
        self.process = subprocess.Popen(
            [str(BINARY), "ui", str(ROOT / "examples" / "ui" / "website.fluxr"), "0"],
            stderr=subprocess.PIPE, text=True,
        )
        self.addCleanup(self.stop)
        startup = self.process.stderr.readline()
        match = re.search(r"http://127\.0\.0\.1:(\d+)", startup)
        self.assertIsNotNone(match, startup)
        self.port = int(match[1])

    def stop(self):
        self.process.terminate()
        try:
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=5)
        self.process.stderr.close()

    def request(self, method, path, body=None, headers=None):
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            h = {"Accept": "application/json, text/event-stream", "Content-Type": "application/json"}
            h.update(headers or {})
            connection.request(method, path, None if body is None else json.dumps(body), h)
            response = connection.getresponse()
            raw = response.read()
            return response.status, json.loads(raw) if raw and "application/json" in (response.getheader("Content-Type") or "") else raw
        finally:
            connection.close()

    def rpc(self, method, params=None):
        status, response = self.request("POST", "/mcp", {
            "id": 1, "jsonrpc": "2.0", "method": method, "params": params or {},
        })
        self.assertEqual(status, 200)
        return response

    def tool(self, name, args=None, fail=False):
        result = self.rpc("tools/call", {"name": name, "arguments": args or {}})["result"]
        content = result["content"][0]["text"]
        self.assertEqual(result["isError"], fail, content)
        return content if fail else json.loads(content)

    def test_chart_injection_and_live_configuration(self):
        root = self.tool("ui_inspect")
        spec = {"node":{"id":"mcp-plot","kind":"chart","props":{"chart_type":"line","points":[3,4,2]}}}
        source = "fluxr 1\npub render 1 ctx uint uint ret call ui_json 1 utf8 " + json.dumps(json.dumps(spec))
        inserted = self.tool("ui_inject", {"expected_revision":root["revision"],"parent":root["node"]["id"],"index":0,"source":source,"context":{}})
        changed = self.tool("ui_apply", {"expected_revision":inserted["revision"],"edits":[{"op":"update","id":"mcp-plot","patch":{"merge_props":{"chart_type":"ohlc","points":[{"open":3,"high":5,"low":2,"close":4}]}}}]})
        self.assertEqual(self.tool("ui_inspect",{"id":"mcp-plot"})["revision"], changed["revision"])
        chart = self.tool("ui_view",{"width":960,"height":620})["nodes"]["mcp-plot"]["chart"]
        self.assertEqual((chart["chart_type"],chart["sampled_points"]),("ohlc",1))

    def test_protocol_and_transport(self):
        hello = self.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "contract", "version": "1"}})
        self.assertEqual(hello["result"]["protocolVersion"], "2025-11-25")
        self.assertEqual(self.request("POST", "/mcp", {"jsonrpc": "2.0", "method": "notifications/initialized"}), (202, b""))
        names = {t["name"] for t in self.rpc("tools/list")["result"]["tools"]}
        self.assertTrue({"ui_apply", "ui_inject", "ui_source", "ui_guide", "ui_event", "ui_theme"} <= names)
        self.assertEqual(self.rpc("bogus")["error"]["code"], -32601)
        self.assertEqual(self.request("GET", "/mcp")[0], 405)
        self.assertEqual(self.request("GET", "/revision", headers={"Host": "invalid.example"})[0], 403)
        self.assertEqual(self.request("POST", "/event", {}, {"Origin": "https://invalid.example"})[0], 403)
        self.assertEqual(self.request("POST", "/mcp", {}, {"MCP-Protocol-Version": "0"})[0], 400)
        for path in ["/", "/client.js", "/style.css"]:
            self.assertEqual(self.request("GET", path)[0], 200)

    def test_injection_events_relayout_and_concurrent_edit(self):
        root = self.tool("ui_inspect")
        rev, parent = root["revision"], root["node"]["id"]
        self.assertTrue(self.tool("ui_catalog", {"query": "data_table"})["builtins"])
        rev = self.tool("ui_define", {"expected_revision": rev, "name": "ack", "source": TEMPLATE})["revision"]
        for component in ("first", "second"):
            rev = self.tool("ui_inject", {"expected_revision": rev, "parent": parent,
                "index": 0, "template": "ack", "context": {"id": component}})["revision"]
        self.assertEqual(self.tool("ui_source", {"id": "first"})["source"], TEMPLATE)
        self.tool("ui_inject", {"expected_revision": rev, "parent": parent,
            "template": "ack", "context": {"id": "first"}}, fail=True)
        self.assertEqual(self.tool("ui_inspect")["revision"], rev)
        status, changed = self.request("POST", "/event", {
            "expected_revision": rev, "id": "first", "event": "click", "value": None,
        })
        self.assertEqual(status, 200, changed)
        rev = changed["revision"]
        self.assertEqual(self.request("GET", f"/changes?since={rev - 1}")[1], {"revision": rev})
        self.assertEqual(self.tool("ui_inspect", {"id": "first"})["node"]["text"], "Received")
        self.assertEqual(self.tool("ui_inspect", {"id": "second"})["node"]["text"], "Ready")
        for width in (320, 1440):
            status, state = self.request("GET", f"/state?width={width}&height=640")
            self.assertEqual(status, 200)
            self.assertEqual(state["revision"], rev)
            self.assertIn("first", state["nodes"])
            self.assertIn("second", state["nodes"])
        # Both callers observed the same revision. Only one batch can publish.
        def rename(text):
            return self.rpc("tools/call", {"name": "ui_apply", "arguments": {
                "expected_revision": rev, "edits": [{"op": "update", "id": "first", "patch": {"text": text}}],
            }})["result"]["isError"]
        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            self.assertEqual(sorted(pool.map(rename, ["One", "Two"])), [False, True])
        rev = self.tool("ui_inspect")["revision"]
        self.tool("ui_apply", {"expected_revision": rev, "edits": [
            {"op": "remove", "id": "second"}, {"op": "remove", "id": "missing"},
        ]}, fail=True)
        self.assertEqual(self.tool("ui_inspect", {"id": "second"})["revision"], rev)
        rev = self.tool("ui_apply", {"expected_revision": rev, "edits": [
            {"op": "remove", "id": "first"},
            {"op": "insert", "parent": parent, "node": {"id": "first", "kind": "text"}},
        ]})["revision"]
        self.assertEqual(self.tool("ui_inspect", {"id": "first"})["owner"], parent)
        self.assertEqual(self.request("GET", "/revision")[1], {"revision": rev})

    def test_handler_replacement_and_waiting_view(self):
        root = self.tool("ui_inspect")
        revision = root["revision"]
        node = "get-started"
        original = self.tool("ui_inspect", {"id": node})["node"]
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
            watch = pool.submit(self.request, "GET", f"/changes?since={revision}")
            updated = self.tool("ui_rebind", {"expected_revision": revision, "id": node, "source": TEMPLATE})
            self.assertEqual(watch.result(timeout=5), (200, {"revision": updated["revision"]}))
        self.assertEqual(self.tool("ui_inspect", {"id": node})["node"], original)
        self.tool("ui_event", {"expected_revision": updated["revision"], "id": node, "event": "click"})
        self.assertEqual(self.tool("ui_inspect", {"id": node})["node"]["text"], "Received")


if __name__ == "__main__":
    unittest.main()
