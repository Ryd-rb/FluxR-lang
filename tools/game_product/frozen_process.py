"""One-process Windows launch guard for an already qualified executable.

This is task-local launch/evidence tooling, not a game-host adapter. A suspended
root is assigned to a job with ActiveProcessLimit=1 before its primary thread
runs. Child launches (including absolute Cargo/rustc paths) fail at the OS
boundary. Completion messages and final accounting are retained, but message
delivery alone is not treated as an exhaustive attempted-process trace.
"""
import _winapi
import ctypes as C
from ctypes import wintypes as W
import hashlib
import json
import msvcrt
import os
from pathlib import Path
import subprocess
import threading
import time

K = C.WinDLL("kernel32", use_last_error=True)
SIZE = C.c_size_t
HANDLE = W.HANDLE


class BasicLimits(C.Structure):
    _fields_ = [("process_time", C.c_int64), ("job_time", C.c_int64),
                ("flags", W.DWORD), ("min_working_set", SIZE), ("max_working_set", SIZE),
                ("active_process_limit", W.DWORD), ("affinity", SIZE),
                ("priority", W.DWORD), ("scheduling", W.DWORD)]


class IoCounters(C.Structure):
    _fields_ = [(name, C.c_uint64) for name in
                ("read_ops", "write_ops", "other_ops", "read_bytes", "write_bytes", "other_bytes")]


class ExtendedLimits(C.Structure):
    _fields_ = [("basic", BasicLimits), ("io", IoCounters), ("process_memory", SIZE),
                ("job_memory", SIZE), ("peak_process_memory", SIZE), ("peak_job_memory", SIZE)]


class CompletionPort(C.Structure):
    _fields_ = [("key", C.c_void_p), ("port", HANDLE)]


class Accounting(C.Structure):
    _fields_ = [("user_time", C.c_int64), ("kernel_time", C.c_int64),
                ("period_user_time", C.c_int64), ("period_kernel_time", C.c_int64),
                ("page_faults", W.DWORD), ("total_processes", W.DWORD),
                ("active_processes", W.DWORD), ("terminated_processes", W.DWORD)]


for name, restype, argtypes in [
    ("CreateJobObjectW", HANDLE, [C.c_void_p, W.LPCWSTR]),
    ("CreateIoCompletionPort", HANDLE, [HANDLE, HANDLE, SIZE, W.DWORD]),
    ("SetInformationJobObject", W.BOOL, [HANDLE, C.c_int, C.c_void_p, W.DWORD]),
    ("QueryInformationJobObject", W.BOOL, [HANDLE, C.c_int, C.c_void_p, W.DWORD, C.c_void_p]),
    ("AssignProcessToJobObject", W.BOOL, [HANDLE, HANDLE]),
    ("ResumeThread", W.DWORD, [HANDLE]),
    ("GetQueuedCompletionStatus", W.BOOL,
     [HANDLE, C.POINTER(W.DWORD), C.POINTER(SIZE), C.POINTER(C.c_void_p), W.DWORD]),
    ("GetProcessTimes", W.BOOL,
     [HANDLE, C.POINTER(W.FILETIME), C.POINTER(W.FILETIME), C.POINTER(W.FILETIME), C.POINTER(W.FILETIME)]),
    ("CloseHandle", W.BOOL, [HANDLE]),
]:
    method = getattr(K, name)
    method.restype, method.argtypes = restype, argtypes


def checked(result):
    if not result:
        raise C.WinError(C.get_last_error())
    return result


class FrozenProcess:
    """The small Popen interface consumed by the qualified HostMux."""
    def __init__(self, command, *, expected_sha256, evidence, stdin=None, stdout=None, desktop=None, env=None, **kwargs):
        if kwargs or stdin != subprocess.PIPE or stdout != subprocess.PIPE:
            raise ValueError("only explicit piped frozen launches are supported")
        self.command = list(map(str, command))
        self.executable = Path(self.command[0]).resolve(strict=True)
        self.evidence = Path(evidence)
        self.evidence.mkdir()  # exclusive attempt directory; never overwrite
        self.before = hashlib.sha256(self.executable.read_bytes()).hexdigest()
        if self.before != expected_sha256:
            raise ValueError("qualified executable digest mismatch")
        self.started_ns = time.time_ns()
        self.messages = []
        self.guard_failed = False
        self.returncode = None
        self._closed = False
        self._stop = threading.Event()
        self.job = checked(K.CreateJobObjectW(None, None))
        self.port = checked(K.CreateIoCompletionPort(HANDLE(-1), None, 0, 1))
        limits = ExtendedLimits()
        limits.basic.flags = 0x8 | 0x2000  # ACTIVE_PROCESS and KILL_ON_JOB_CLOSE; no breakaway
        limits.basic.active_process_limit = 1
        checked(K.SetInformationJobObject(self.job, 9, C.byref(limits), C.sizeof(limits)))
        port = CompletionPort(1, self.port)
        checked(K.SetInformationJobObject(self.job, 7, C.byref(port), C.sizeof(port)))
        read_in, write_in = os.pipe()
        read_out, write_out = os.pipe()
        self.error_file = (self.evidence / "stderr.log").open("xb", buffering=0)
        child_handles = [msvcrt.get_osfhandle(fd) for fd in (read_in, write_out, self.error_file.fileno())]
        for handle in child_handles:
            os.set_handle_inheritable(handle, True)
        startup = subprocess.STARTUPINFO()
        if desktop is not None:
            startup.lpDesktop = desktop
        startup.dwFlags = subprocess.STARTF_USESTDHANDLES | subprocess.STARTF_USESHOWWINDOW
        startup.wShowWindow = subprocess.SW_HIDE
        startup.hStdInput, startup.hStdOutput, startup.hStdError = child_handles
        startup.lpAttributeList = {"handle_list": child_handles}
        environment = {**os.environ, **(env or {}), "PATH": ""}
        process = thread = None
        try:
            process, thread, self.pid, self.thread_id = _winapi.CreateProcess(
                str(self.executable), subprocess.list2cmdline(self.command), None, None, True,
                0x4 | 0x8 | 0x400,  # suspended, detached (no console host), Unicode environment
                environment, str(self.executable.parent), startup)
            self.handle = process
            checked(K.AssignProcessToJobObject(self.job, process))
            created, exited, kernel, user = (W.FILETIME() for _ in range(4))
            checked(K.GetProcessTimes(process, C.byref(created), C.byref(exited),
                                      C.byref(kernel), C.byref(user)))
            self.creation_filetime = (created.dwHighDateTime << 32) | created.dwLowDateTime
            self.stdin = os.fdopen(write_in, "wb", buffering=0)
            self.stdout = os.fdopen(read_out, "rb", buffering=0)
            self.monitor = threading.Thread(target=self._monitor, daemon=True, name="game-product-job-guard")
            self.monitor.start()
            self._save_start()
            if K.ResumeThread(thread) == 0xffffffff:
                raise C.WinError(C.get_last_error())
        except BaseException:
            if process:
                _winapi.TerminateProcess(process, 99)
            K.CloseHandle(self.job)
            K.CloseHandle(self.port)
            raise
        finally:
            if thread:
                _winapi.CloseHandle(thread)
            for handle in child_handles:
                os.set_handle_inheritable(handle, False)
            os.close(read_in)
            os.close(write_out)

    def _save_start(self):
        (self.evidence / "start.json").write_text(json.dumps(dict(
            executable=str(self.executable), command=self.command, sha256=self.before,
            pid=self.pid, creation_filetime=self.creation_filetime, started_ns=self.started_ns,
            guard="Windows Job ActiveProcessLimit=1 assigned while suspended; no breakaway",
            path="empty", native_thread_creation="allowed", child_process_creation="denied",
            process_messages="not guaranteed exhaustive; enforcement does not depend on them"
        ), indent=2) + "\n")

    def _monitor(self):
        with (self.evidence / "job-events.jsonl").open("x", encoding="utf-8") as output:
            while not self._stop.is_set():
                if self.error_file.tell() > 32 * 1024 * 1024:
                    self.guard_failed = True
                    self.terminate()
                    break
                message, key, value = W.DWORD(), SIZE(), C.c_void_p()
                result = K.GetQueuedCompletionStatus(self.port, C.byref(message), C.byref(key),
                                                     C.byref(value), 50)
                if not result:
                    error = C.get_last_error()
                    if error == 258:  # WAIT_TIMEOUT
                        continue
                    self.guard_failed = True
                    output.write(json.dumps(dict(monitor_error=error)) + "\n")
                    output.flush()
                    break
                event = dict(message=message.value, process_id=value.value, elapsed_ns=time.time_ns()-self.started_ns)
                self.messages.append(event)
                output.write(json.dumps(event) + "\n")
                output.flush()
                if message.value == 3 or (message.value == 6 and value.value != self.pid):
                    self.guard_failed = True

    def poll(self):
        if _winapi.WaitForSingleObject(self.handle, 0) == _winapi.WAIT_OBJECT_0:
            self.returncode = _winapi.GetExitCodeProcess(self.handle)
        return self.returncode

    def terminate(self):
        # Exact handle created by this guard; never discover/kill by PID.
        if self.poll() is None:
            _winapi.TerminateProcess(self.handle, 99)

    def wait(self, timeout=None):
        millis = _winapi.INFINITE if timeout is None else min(0xfffffffe, int(timeout*1000))
        if _winapi.WaitForSingleObject(self.handle, millis) == _winapi.WAIT_TIMEOUT:
            raise subprocess.TimeoutExpired(self.command, timeout)
        self.returncode = _winapi.GetExitCodeProcess(self.handle)
        if not self._closed:
            self._stop.set()
            self.monitor.join(2)
            account = Accounting()
            checked(K.QueryInformationJobObject(self.job, 1, C.byref(account), C.sizeof(account), None))
            after = hashlib.sha256(self.executable.read_bytes()).hexdigest()
            verified = not self.guard_failed and account.total_processes == 1 and after == self.before
            (self.evidence / "finish.json").write_text(json.dumps(dict(
                pid=self.pid, creation_filetime=self.creation_filetime, exit_code=self.returncode,
                sha256_before=self.before, sha256_after=after, digest_unchanged=after == self.before,
                total_processes=account.total_processes, active_processes=account.active_processes,
                guard_failed=self.guard_failed, verified_single_process=verified,
                successful_child_process_launches=account.total_processes-1,
                compiler_invocations="zero successful child launches enforced; attempts fail the exercise when reported",
                messages=self.messages), indent=2) + "\n")
            self.error_file.close()
            self.stdout.close()
            K.CloseHandle(self.handle)
            K.CloseHandle(self.job)
            K.CloseHandle(self.port)
            self._closed = True
        return self.returncode
