"""Trusted loopback broker and persistent author client; standard library only.

One broker owns one unchanged host process. It forwards bounded authenticated
envelopes and correlates replies; all game state and scheduling stay in Rust.
Never log request envelopes: they contain credentials.
"""
import argparse
import json
import os
from pathlib import Path
import queue
import secrets
import socket
import socketserver
import subprocess
import sys
import threading

MAX_BYTES = 262_144
MAX_PENDING = 16


def failure(code, message, request_id=""):
    return dict(protocol="fluxr-game-authoring-v1", request_id=request_id,
                outcome="error", result=None, error=dict(code=code, message=message))


class HostMux:
    def __init__(self, executable, config, rendered=False):
        command = [str(Path(executable).resolve()), "--authoring", str(Path(config).resolve())]
        if rendered:
            command.append("--render")
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.lock = threading.Lock()
        self.write_lock = threading.Lock()
        self.slots = threading.BoundedSemaphore(MAX_PENDING)
        self.recovery_slots = threading.BoundedSemaphore(MAX_PENDING)
        self.pending = {}
        self.sequence = 0
        self.closed = False
        self.reader = threading.Thread(target=self._read, name="author-replies", daemon=True)
        self.reader.start()

    def _read(self):
        try:
            while True:
                raw = self.process.stdout.readline(MAX_BYTES + 1)
                if not raw or len(raw) > MAX_BYTES:
                    break
                response = json.loads(raw)
                with self.lock:
                    pending = self.pending.pop(response.get("request_id"), None)
                if pending:
                    original_id, result, admission = pending
                    response["request_id"] = original_id
                    result.put_nowait(response)
                    admission.release()
        except (ValueError, OSError):
            pass
        finally:
            with self.lock:
                self.closed = True
                pending, self.pending = self.pending, {}
            for original_id, result, admission in pending.values():
                result.put_nowait(failure("outcome_unknown", "host disconnected; observe before retrying mutations", original_id))
                admission.release()

    def request(self, envelope, timeout=30):
        original_id = envelope.get("request_id", "")
        if not isinstance(original_id, str) or len(original_id) > 96:
            return failure("invalid_argument", "bounded correlation ID required")
        if len(json.dumps(envelope).encode()) > MAX_BYTES:
            return failure("capacity", "request byte bound", original_id)
        # Recovery has a separate bounded lane: timed-out ordinary requests
        # retain their slots, but cannot prevent authenticated socket cleanup.
        recovery = envelope.get("action", {}).get("kind") == "disconnect"
        admission = self.recovery_slots if recovery else self.slots
        if not admission.acquire(blocking=False):
            return failure("capacity", "broker outstanding request bound", original_id)
        result = queue.Queue(1)
        with self.lock:
            if self.closed:
                admission.release()
                return failure("outcome_unknown", "host is disconnected", original_id)
            self.sequence += 1
            internal_id = f"mux_{self.sequence}"
            self.pending[internal_id] = (original_id, result, admission)
        forwarded = dict(envelope, request_id=internal_id)
        try:
            raw = json.dumps(forwarded, separators=(",", ":")).encode() + b"\n"
            if len(raw) > MAX_BYTES:
                raise ValueError("request capacity")
            with self.write_lock:
                self.process.stdin.write(raw)
                self.process.stdin.flush()
        except (OSError, ValueError):
            with self.lock:
                removed = self.pending.pop(internal_id, None)
            if removed:
                admission.release()
            return failure("outcome_unknown", "request delivery failed; observe before retry", original_id)
        try:
            return result.get(timeout=timeout)
        except queue.Empty:
            # Keep its bounded pending slot until a real reply or host EOF.
            # Releasing here could admit unbounded work with unknown outcomes.
            return failure("outcome_unknown", "reply deadline; do not automatically retry mutations", original_id)

    def close(self):
        with self.write_lock:
            if self.process.stdin and not self.process.stdin.closed:
                self.process.stdin.close()
        try:
            return self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            return None  # physical stop is unknown; never claim it completed


class LocalBroker(socketserver.ThreadingTCPServer):
    allow_reuse_address = False
    daemon_threads = True

    def __init__(self, address, host):
        self.host = host
        self.connections = threading.BoundedSemaphore(MAX_PENDING)
        self.authors = set()
        self.author_lock = threading.Lock()
        super().__init__(address, Handler)

    def process_request(self, request, address):
        if not self.connections.acquire(blocking=False):
            request.close()
            return
        try:
            super().process_request(request, address)
        except Exception:
            self.connections.release()
            raise

    def process_request_thread(self, request, address):
        try:
            super().process_request_thread(request, address)
        finally:
            self.connections.release()

    def handle_error(self, request, address):
        pass  # no request/credential traceback in retained logs


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(120)
        identity = None
        credential = None
        uncertain_connection = False
        try:
            while True:
                raw = self.rfile.readline(MAX_BYTES + 1)
                if not raw:
                    break
                if len(raw) > MAX_BYTES:
                    self.wfile.write(json.dumps(failure("capacity", "request byte bound")).encode() + b"\n")
                    break
                try:
                    envelope = json.loads(raw)
                    author = envelope["author"]
                    action = envelope["action"]["kind"]
                    if not isinstance(author, str):
                        raise ValueError()
                    reserved = False
                    if identity is None:
                        if action != "connect":
                            raise ValueError()
                        with self.server.author_lock:
                            if author in self.server.authors:
                                response = failure("capacity", "author already has a connected local client", envelope.get("request_id", ""))
                            else:
                                self.server.authors.add(author)
                                reserved = True
                        if reserved:
                            response = self.server.host.request(envelope)
                            if response["outcome"] == "ok":
                                identity, credential = author, envelope["credential_hex"]
                                self.connection.settimeout(3600)
                            elif response.get("error", {}).get("code") == "outcome_unknown":
                                # A connect may have committed even if its reply
                                # missed the deadline. Close and authenticate a
                                # cleanup; never leave an unowned live session.
                                identity, credential = author, envelope["credential_hex"]
                                uncertain_connection = True
                            else:
                                with self.server.author_lock:
                                    self.server.authors.discard(author)
                    elif author != identity:
                        response = failure("unauthorized", "one authenticated author per connection", envelope.get("request_id", ""))
                    else:
                        response = self.server.host.request(envelope)
                    self.wfile.write(json.dumps(response, separators=(",", ":")).encode() + b"\n")
                    self.wfile.flush()
                    if uncertain_connection or (action == "disconnect" and response["outcome"] == "ok"):
                        break
                except (ValueError, TypeError, KeyError):
                    self.wfile.write(json.dumps(failure("invalid_argument", "invalid local author envelope")).encode() + b"\n")
                    break
        except OSError:
            pass
        finally:
            if identity is not None:
                self.server.host.request(dict(protocol="fluxr-game-authoring-v1", request_id="socket_cleanup", author=identity,
                                              credential_hex=credential, action=dict(kind="disconnect")), timeout=10)
                with self.server.author_lock:
                    self.server.authors.discard(identity)


class Author:
    def __init__(self, port, author, secret):
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=30)
        self.stream = self.socket.makefile("rwb", buffering=0)
        self.author, self.credential = author, secret.encode().hex()
        self.sequence = 0
        connected = self.send(dict(kind="connect"))
        if connected["outcome"] != "ok":
            self.stream.close(); self.socket.close()
            raise RuntimeError("author connection rejected")
        self.client_id = connected["result"]["client"]

    def send(self, action):
        self.sequence += 1
        envelope = dict(protocol="fluxr-game-authoring-v1", request_id=f"request_{self.sequence}",
                        author=self.author, credential_hex=self.credential, action=action)
        raw = json.dumps(envelope, separators=(",", ":")).encode() + b"\n"
        if len(raw) > MAX_BYTES:
            raise ValueError("request byte bound")
        self.socket.sendall(raw)
        response = self.stream.readline(MAX_BYTES + 1)
        if not response or len(response) > MAX_BYTES:
            raise RuntimeError("host outcome unknown; observe before retry")
        return json.loads(response)

    def tools(self, operation):
        return self.send(dict(kind="tools", request=dict(protocol="fluxr-game-agent-tools-v1",
                         request_id=f"tool_{self.sequence+1}", operation=operation)))

    def authoring(self, operation):
        return self.send(dict(kind="author", operation=operation))

    def close(self):
        try:
            self.send(dict(kind="disconnect"))
        finally:
            self.stream.close(); self.socket.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    provision = sub.add_parser("provision")
    provision.add_argument("output", type=Path)
    provision.add_argument("manifest", type=Path)
    provision.add_argument("--schema", type=Path)
    serve = sub.add_parser("serve")
    serve.add_argument("executable"); serve.add_argument("config")
    serve.add_argument("--port", type=int, default=0); serve.add_argument("--render", action="store_true")
    client = sub.add_parser("client")
    client.add_argument("port", type=int); client.add_argument("author")
    client.add_argument("--credential-env", default="FLUXR_AUTHOR_SECRET")
    args = parser.parse_args()
    if args.command == "provision":
        args.output.mkdir()  # new task-local directory; never replace credentials
        (args.output / "captures").mkdir()
        credentials = {name: secrets.token_urlsafe(32) for name in ("movement", "combat", "enemies", "scene_assets")}
        config = dict(authors={p:s.encode().hex() for p,s in credentials.items()}, projects={"game":dict(manifest=str(args.manifest.resolve()),
                      checkpoint_schema=json.loads(args.schema.read_text()) if args.schema else None, conformance_checkpoints=False)}, capture_root="captures")
        (args.output / "config.json").write_text(json.dumps(config, indent=2) + "\n")
        (args.output / "credentials.json").write_text(json.dumps(credentials, indent=2) + "\n")
        print("Created private config.json and credentials.json; deliver each author's secret privately. No authors were started.")
    elif args.command == "serve":
        host = HostMux(args.executable, args.config, args.render)
        try:
            with LocalBroker(("127.0.0.1", args.port), host) as broker:
                print(json.dumps(dict(port=broker.server_address[1], host_pid=host.process.pid)), flush=True)
                try:
                    broker.serve_forever(poll_interval=0.1)
                except KeyboardInterrupt:
                    pass
        finally:
            code = host.close()
            print(json.dumps(dict(host_exit_code=code, physical_stop_known=code is not None)), flush=True)
    else:
        author = Author(args.port, args.author, os.environ[args.credential_env])
        print(json.dumps(dict(client=author.client_id)), flush=True)
        try:
            while True:
                line = sys.stdin.buffer.readline(MAX_BYTES + 1)
                if not line:
                    break
                if len(line) > MAX_BYTES:
                    raise ValueError("request byte bound")
                action = json.loads(line)
                response = author.send(action)
                print(json.dumps(response), flush=True)
        finally:
            author.close()


if __name__ == "__main__":
    main()
