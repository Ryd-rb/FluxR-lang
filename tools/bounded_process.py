"""Bounded capture for trusted local subprocesses.

This is not a sandbox. POSIX process groups bound ordinary descendants; hostile
native code requires a separately qualified isolation boundary. Historical byte
limit names remain available for compatibility with the private trial collector.
"""
from __future__ import annotations

from dataclasses import dataclass
from hashlib import sha256
import math
import os
from pathlib import Path
import selectors
import signal
import subprocess
import time

MAX_PROMPT_BYTES = 2 * 1024 * 1024
DEFAULT_EVENT_BYTES = 8 * 1024 * 1024
DEFAULT_ERROR_BYTES = 2 * 1024 * 1024


def file_digest(path):
    hasher = sha256()
    size = 0
    with Path(path).open("rb") as stream:
        while chunk := stream.read(65536):
            hasher.update(chunk)
            size += len(chunk)
    return {"sha256": hasher.hexdigest(), "bytes": size}


@dataclass(frozen=True)
class ProcessResult:
    terminal: str
    exit_code: int | None
    seconds: float
    process_started: bool
    detail: str | None = None


def _positive_limit(value, name):
    if type(value) is not int or value <= 0:
        raise ValueError(f"{name} must be a positive integer")
    return value


def run_bounded(command, payload, cwd, stdout_path, stderr_path, *, timeout_seconds,
                max_stdout_bytes=DEFAULT_EVENT_BYTES, max_stderr_bytes=DEFAULT_ERROR_BYTES):
    """Capture bounded files without buffering an unbounded pipe in memory.

    No shell is invoked. Parent exit does not allow a child retaining an output
    pipe to keep this call alive forever. All timeout/cancellation/output-limit
    paths kill the process group, wait for the leader, then close local pipes.
    """
    _positive_limit(max_stdout_bytes, "max_stdout_bytes")
    _positive_limit(max_stderr_bytes, "max_stderr_bytes")
    if (isinstance(timeout_seconds, bool) or not isinstance(timeout_seconds, (int, float))
            or not math.isfinite(timeout_seconds) or timeout_seconds <= 0):
        raise ValueError("timeout_seconds must be finite and positive")
    if len(payload) > MAX_PROMPT_BYTES:
        raise ValueError("prompt exceeds byte limit")
    started = time.monotonic()
    process = None
    terminal, detail = "exited", None
    with open(stdout_path, "wb") as stdout, open(stderr_path, "wb") as stderr:
        if os.name != "posix":
            return ProcessResult("unsupported_platform", None, 0.0, False,
                                 "bounded provider collection currently requires POSIX")
        selector = selectors.DefaultSelector()
        try:
            try:
                process = subprocess.Popen(command, cwd=cwd, stdin=subprocess.PIPE,
                                           stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                           start_new_session=True)
            except OSError as error:
                return ProcessResult("launch_error", None, time.monotonic() - started,
                                     False, f"{type(error).__name__}: {error}")
            states = {}
            for pipe, output, limit in ((process.stdout, stdout, max_stdout_bytes),
                                        (process.stderr, stderr, max_stderr_bytes)):
                os.set_blocking(pipe.fileno(), False)
                states[pipe] = [output, limit, 0]
                selector.register(pipe, selectors.EVENT_READ)
            os.set_blocking(process.stdin.fileno(), False)
            if payload:
                selector.register(process.stdin, selectors.EVENT_WRITE)
            else:
                process.stdin.close()
            sent = 0
            while selector.get_map():
                remaining = timeout_seconds - (time.monotonic() - started)
                if remaining <= 0:
                    terminal = "timeout"
                    break
                for key, _ in selector.select(min(0.05, remaining)):
                    pipe = key.fileobj
                    if pipe is process.stdin:
                        try:
                            sent += os.write(pipe.fileno(), payload[sent:sent + 65536])
                        except BrokenPipeError:
                            sent = len(payload)
                        if sent == len(payload):
                            selector.unregister(pipe)
                            pipe.close()
                        continue
                    try:
                        chunk = os.read(pipe.fileno(), 65536)
                    except BlockingIOError:
                        continue
                    if not chunk:
                        selector.unregister(pipe)
                        pipe.close()
                        continue
                    output, limit, count = states[pipe]
                    output.write(chunk[:max(0, limit - count)])
                    states[pipe][2] += len(chunk)
                    if count + len(chunk) > limit:
                        terminal = "output_limit"
                        detail = "stdout" if pipe is process.stdout else "stderr"
                        break
                if terminal != "exited":
                    break
            if terminal == "exited":
                try:
                    process.wait(timeout=max(0.001, timeout_seconds - (time.monotonic() - started)))
                except subprocess.TimeoutExpired:
                    terminal = "timeout"
        except KeyboardInterrupt:
            terminal = "cancelled"
        except Exception as error:
            terminal, detail = "controller_error", f"{type(error).__name__}: {error}"
        finally:
            selector.close()
            if process is not None:
                # Also remove ordinary descendants after a successful parent exit.
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                process.wait()
                for pipe in (process.stdin, process.stdout, process.stderr):
                    pipe.close()
    return ProcessResult(terminal, process.returncode if process else None,
                         time.monotonic() - started, process is not None, detail)
