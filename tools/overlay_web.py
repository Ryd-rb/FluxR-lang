"""Serve the local FluxR development overlay and its session-scoped file inboxes."""
import argparse
import json
import mimetypes
import os
from pathlib import Path
import re
import secrets
import tempfile
from http.server import BaseHTTPRequestHandler, HTTPServer
from urllib.parse import urlsplit
try:
    from . import overlay_protocol
    from .overlay_web_v2 import BridgeError, V2Bridge
except ImportError:
    import overlay_protocol
    from overlay_web_v2 import BridgeError, V2Bridge

ASSETS = Path(__file__).with_name("dev-overlay")
LIMIT = 1024 * 1024


def publish(path, value, *, wire=False):
    """Atomically expose complete JSON to local readers."""
    bounded = overlay_protocol.encoded(value).decode("utf-8") if wire else None
    pending = None
    try:
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent,
                                         prefix=path.name + ".", suffix=".pending",
                                         delete=False) as file:
            pending = Path(file.name)
            if wire:
                file.write(bounded)
            else:
                json.dump(value, file, ensure_ascii=False, indent=2)
                file.write("\n")
        pending.replace(path)
        pending = None
    finally:
        if pending is not None:
            pending.unlink(missing_ok=True)


class OverlayServer(HTTPServer):
    def __init__(self, web, root, config, port, demo):
        self.web = web.resolve()
        self.root = root.resolve()
        self.config = config
        self.demo = demo
        self.sessions = {}
        self.v2 = V2Bridge(self.root, self.web, lambda path, value: publish(path, value, wire=True))
        super().__init__(("127.0.0.1", port), Handler)


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.connection.settimeout(4)

    def send(self, code, body=b"", mime="application/json"):
        self.send_response(code)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.end_headers()
        self.wfile.write(body)

    def json(self, value):
        self.send(200, json.dumps(value).encode())

    def local(self):
        host = self.headers.get("Host", "")
        port = self.server.server_port
        if host not in (f"127.0.0.1:{port}", f"localhost:{port}"):
            self.send(403)
            return False
        if self.command == "POST" and self.headers.get("Origin") != f"http://{host}":
            self.send(403)
            return False
        return True

    def do_GET(self):
        if not self.local():
            return
        path = urlsplit(self.path).path
        if path == "/__fluxr/config":
            self.json(self.server.config)
            return
        if path.startswith("/__fluxr/v2/"):
            try:
                match = re.fullmatch(r"/__fluxr/v2/(session-[a-f0-9]{32})/(preview|activity)", path)
                if not match:
                    self.send(404)
                    return
                result = (self.server.v2.preview(match[1]) if match[2] == "preview"
                          else self.server.v2.activity(match[1]))
                self.send(204 if result is None else 200,
                          b"" if result is None else overlay_protocol.encoded(result))
            except BridgeError as err:
                self.send(err.status, overlay_protocol.encoded({"code": err.code, "message": str(err)}))
            except (ValueError, KeyError, TypeError, UnicodeError, OverflowError, RecursionError) as err:
                self.send(400, str(err).encode(), "text/plain")
            except OSError as err:
                self.send(500, str(err).encode(), "text/plain")
            return
        if path.startswith("/__fluxr/") and path not in ("/__fluxr/overlay.js", "/__fluxr/session-v2.js"):
            match = re.fullmatch(r"/__fluxr/(session-[a-f0-9]{32})/preview", path)
            session = self.server.sessions.get(match[1]) if match else None
            if session is None:
                self.send(404)
                return
            attempt = session["attempt"]
            source = self.server.root / match[1] / f"preview-{attempt}.fluxr"
            try:
                with source.open("rb") as file:
                    data = file.read(LIMIT + 1)
                if len(data) > LIMIT:
                    raise ValueError("Preview exceeds 1 MiB")
                self.json({"attempt": attempt, "source": data.decode("utf-8-sig")})
            except FileNotFoundError:
                self.send(204)
            except (UnicodeError, ValueError) as err:
                try:
                    self.finish_attempt(match[1], session, attempt, False, str(err))
                except OSError as write_error:
                    self.send(500, str(write_error).encode(), "text/plain")
                else:
                    self.send(204)
            except OSError as err:
                self.send(500, str(err).encode(), "text/plain")
            return
        if path in ("/__fluxr/overlay.js", "/__fluxr/session-v2.js"):
            source = ASSETS / path.rsplit("/", 1)[1]
        elif path == "/playback.js" and self.server.demo:
            source = ASSETS / "playback.js"
        else:
            source = (self.server.web / (path.lstrip("/") or "index.html")).resolve()
            if not source.is_relative_to(self.server.web):
                self.send(403)
                return
        try:
            self.send(200, source.read_bytes(), mimetypes.guess_type(source.name)[0] or "application/octet-stream")
        except OSError:
            self.send(404)

    def finish_attempt(self, name, session, attempt, accepted, error):
        publish(self.server.root / name / f"receipt-{attempt}.json",
                {"accepted": accepted, "error": error, "next_file": f"preview-{attempt + 1}.fluxr"})
        session["attempt"] += 1

    def do_POST(self):
        if not self.local():
            return
        try:
            if self.headers.get_content_type() != "application/json":
                raise ValueError("Expected JSON")
            length = int(self.headers.get("Content-Length", "0"))
            versioned = self.path.startswith("/__fluxr/v2/")
            if not 0 < length <= (overlay_protocol.MAX_WIRE if versioned else LIMIT):
                raise ValueError("Invalid request length")
            raw = self.rfile.read(length)
            if versioned:
                body = overlay_protocol.decode(raw)
                if self.path == "/__fluxr/v2/session":
                    result = self.server.v2.open(body)
                else:
                    match = re.fullmatch(r"/__fluxr/v2/(session-[a-f0-9]{32})/(report|preview|receipt)", self.path)
                    if not match:
                        self.send(404)
                        return
                    action = {"report": self.server.v2.report, "preview": self.server.v2.admit,
                              "receipt": self.server.v2.receipt}[match[2]]
                    result = action(match[1], body)
                self.send(200, overlay_protocol.encoded(result))
                return
            body = json.loads(raw)
            if self.path == "/__fluxr/report":
                self.report(body)
                return
            match = re.fullmatch(r"/__fluxr/(session-[a-f0-9]{32})/receipt", self.path)
            session = self.server.sessions.get(match[1]) if match else None
            if session is None:
                self.send(404)
                return
            if "schema" in body:
                raise ValueError("Expected v1 receipt; explicitly negotiate v2")
            attempt = session["attempt"]
            if body["attempt"] == attempt:
                if type(body["accepted"]) is not bool:
                    raise ValueError("Invalid receipt")
                self.finish_attempt(match[1], session, attempt, body["accepted"], body.get("error"))
            elif body["attempt"] != attempt - 1:
                raise ValueError("Stale receipt")
            self.send(204)
        except BridgeError as err:
            self.send(err.status, overlay_protocol.encoded({"code": err.code, "message": str(err)}))
        except (ValueError, KeyError, TypeError, UnicodeError, OverflowError, RecursionError) as err:
            self.send(400, str(err).encode(), "text/plain")
        except OSError as err:
            self.send(500, str(err).encode(), "text/plain")

    def report(self, body):
        report = body["report"]
        if report["schema"] != "fluxr-development-report-v1":
            raise ValueError("Invalid report")
        name = body.get("session")
        new_session = name is None
        if new_session:
            name = "session-" + secrets.token_hex(16)
            session = {"attempt": 1, "reports": 0}
        else:
            session = self.server.sessions[name]
        directory = self.server.root / name
        n = session["reports"] + 1
        report.update(host="web", app=body["app"], app_root=str(self.server.web), preview={
            "directory": str(directory), "next_file": f"preview-{session['attempt']}.fluxr",
            "format": body["instructions"], "guarantee": "legacy_unpinned",
            "delivery": "Write a temporary file here and rename it to next_file. Read receipt-N.json for the outcome and the next filename."})
        if new_session:
            directory.mkdir(parents=True)
        try:
            publish(directory / f"report-{n}.json", report)
        except Exception:
            if new_session:
                # Only this call created the directory. Preserve any other files.
                try:
                    directory.rmdir()
                except OSError:
                    pass
            raise
        session["reports"] = n
        if new_session:
            self.server.sessions[name] = session
        self.json({"session": name})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--web", type=Path, default=ASSETS.parents[1] / "web")
    parser.add_argument("--port", type=int, default=58843)
    parser.add_argument("--report-dir", type=Path)
    parser.add_argument("--config", type=Path, default=os.getenv("FLUXR_OVERLAY_CONFIG"))
    parser.add_argument("--custom-app", action="store_true", help="Use the app's own playback module")
    args = parser.parse_args()
    config = json.loads(args.config.read_text(encoding="utf-8-sig")) if args.config else {}
    root = args.report_dir or Path(config.get("report_dir", ".fluxr-dev"))
    with OverlayServer(args.web, root, config, args.port, not args.custom_app) as server:
        print(f"Development overlay at http://127.0.0.1:{server.server_port} · reports in {root.resolve()}", flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
