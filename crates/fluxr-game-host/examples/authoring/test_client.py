"""Lightweight transport unit checks. No game/image/agent execution or Rust build."""
import importlib.util
import json
from pathlib import Path
import queue
import threading
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("authoring_client", Path(__file__).with_name("client.py"))
client = importlib.util.module_from_spec(spec)
spec.loader.exec_module(client)


class Pipe:
    def __init__(self, process):
        self.process, self.closed = process, False

    def write(self, raw):
        self.process.request(json.loads(raw))
        return len(raw)

    def flush(self):
        pass

    def close(self):
        self.closed = True
        self.process.output.put(b"")


class Read:
    def __init__(self, process):
        self.process = process

    def readline(self, limit):
        return self.process.output.get(timeout=5)


class FakeHost:
    def __init__(self, mode="auto"):
        self.mode, self.output = mode, queue.Queue()
        self.stdin, self.stdout = Pipe(self), Read(self)
        self.lock, self.held = threading.Lock(), []
        self.disconnected = threading.Event()
        self.pid = 1

    def request(self, envelope):
        action = envelope["action"]
        if action["kind"] == "disconnect":
            self.disconnected.set()
        response = dict(protocol="fluxr-game-authoring-v1", request_id=envelope["request_id"],
                        outcome="ok", result=dict(value=action.get("value"), client="fixture_client"), error=None)
        raw = json.dumps(response).encode() + b"\n"
        if self.mode == "auto" or action["kind"] == "disconnect":
            self.output.put(raw)
        elif self.mode == "reverse":
            with self.lock:
                self.held.append(raw)
                if len(self.held) == 2:
                    for item in reversed(self.held):
                        self.output.put(item)
                    self.held.clear()

    def wait(self, timeout):
        return 0


def envelope(value):
    return dict(protocol="fluxr-game-authoring-v1", request_id="same_external_id", author="fixture",
                credential_hex="00" * 16, action=dict(kind="fixture", value=value))


class TransportTests(unittest.TestCase):
    def mux(self, fake):
        with patch.object(client.subprocess, "Popen", return_value=fake):
            return client.HostMux("fixture-host.exe", "fixture-config.json")

    def test_out_of_order_replies_and_duplicate_external_ids_route_independently(self):
        fake = FakeHost("reverse")
        mux = self.mux(fake)
        result = {}
        threads = [threading.Thread(target=lambda n=n: result.update({n: mux.request(envelope(n))})) for n in range(2)]
        try:
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join(5)
                self.assertFalse(thread.is_alive())
            for n in range(2):
                self.assertEqual(result[n]["result"]["value"], n)
                self.assertEqual(result[n]["request_id"], "same_external_id")
        finally:
            mux.close()

    def test_unknown_outcomes_keep_bounded_admission_until_host_settles(self):
        fake = FakeHost("mute")
        mux = self.mux(fake)
        try:
            for _ in range(client.MAX_PENDING):
                self.assertEqual(mux.request(envelope(0), timeout=0.001)["error"]["code"], "outcome_unknown")
            self.assertEqual(len(mux.pending), client.MAX_PENDING)
            self.assertEqual(mux.request(envelope(0))["error"]["code"], "capacity")
        finally:
            mux.close()
            mux.reader.join(5)
        self.assertFalse(mux.pending)

    def test_disconnect_has_bounded_admission_when_ordinary_outcomes_are_unknown(self):
        fake = FakeHost("mute")
        mux = self.mux(fake)
        try:
            for _ in range(client.MAX_PENDING):
                self.assertEqual(mux.request(envelope(0), timeout=0.001)["error"]["code"], "outcome_unknown")
            cleanup = envelope(0)
            cleanup["action"] = dict(kind="disconnect")
            self.assertEqual(mux.request(cleanup)["outcome"], "ok")
            self.assertTrue(fake.disconnected.is_set())
            self.assertEqual(len(mux.pending), client.MAX_PENDING)
            self.assertEqual(mux.request(envelope(0))["error"]["code"], "capacity")
        finally:
            mux.close(); mux.reader.join(5)

    def test_request_overflow_does_not_enter_host(self):
        mux = self.mux(FakeHost())
        try:
            self.assertEqual(mux.request(envelope("x" * client.MAX_BYTES))["error"]["code"], "capacity")
            self.assertFalse(mux.pending)
        finally:
            mux.close()

    def test_unknown_connect_closes_socket_and_sends_authenticated_cleanup(self):
        class UnknownConnect:
            disconnected = threading.Event()
            def request(self, request, timeout=30):
                if request["action"]["kind"] == "disconnect":
                    self.disconnected.set()
                return client.failure("outcome_unknown", "fixture reply lost")
        host = UnknownConnect()
        server = client.LocalBroker(("127.0.0.1", 0), host)
        thread = threading.Thread(target=lambda: server.serve_forever(poll_interval=0.01))
        thread.start()
        try:
            sock = client.socket.create_connection(server.server_address, timeout=5)
            with sock, sock.makefile("rb") as stream:
                request = envelope(0)
                request["action"] = dict(kind="connect")
                sock.sendall(json.dumps(request).encode() + b"\n")
                self.assertEqual(json.loads(stream.readline())["error"]["code"], "outcome_unknown")
                self.assertTrue(host.disconnected.wait(5))
                self.assertEqual(stream.readline(), b"")
            with server.author_lock:
                self.assertFalse(server.authors)
        finally:
            server.shutdown(); server.server_close(); thread.join(5)

    def test_socket_loss_sends_authenticated_disconnect_cleanup(self):
        fake = FakeHost()
        mux = self.mux(fake)
        server = client.LocalBroker(("127.0.0.1", 0), mux)
        thread = threading.Thread(target=lambda: server.serve_forever(poll_interval=0.01))
        thread.start()
        try:
            author = client.Author(server.server_address[1], "fixture", "fixture-only-secret")
            # Simulate process/socket loss, without an explicit disconnect RPC.
            author.stream.close(); author.socket.close()
            self.assertTrue(fake.disconnected.wait(5))
        finally:
            server.shutdown(); server.server_close(); thread.join(5); mux.close()


if __name__ == "__main__":
    unittest.main()
