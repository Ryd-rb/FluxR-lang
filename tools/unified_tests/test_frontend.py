"""Run with FLUXR_TEST_COMPILER naming an already built fluxr-cli.

No compiler bootstrap, native execution or image checks occur in this suite.
"""
from contextlib import redirect_stderr, redirect_stdout
import copy
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import fluxr


def corpus():
    for case in json.loads(Path(__file__).with_name("frontend_corpus.json").read_text(encoding="utf-8")):
        source = case["source"] + "".join(case.get("repeat", "").replace("{index}", str(i)) for i in range(case.get("count", 0)))
        source += case.get("suffix", "") + case.get("suffix_repeat", "") * case.get("suffix_count", 0)
        yield case, source.encode()


class AuthoritativeFrontend(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.compiler = Path(os.environ["FLUXR_TEST_COMPILER"]).resolve()
        cls.frontend = fluxr.Frontend(cls.compiler)

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="fluxr-frontend-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.source = self.root / "source"
        self.source.mkdir()
        (self.source / "Cargo.toml").write_text('[package]\nname="frontend-fixture"\nversion="0.1.0"\nedition="2024"\n')
        (self.source / "Cargo.lock").write_text('version=4\n[[package]]\nname="frontend-fixture"\nversion="0.1.0"\n')
        self.manifest = self.source / "project.json"
        self.manifest.write_text(json.dumps({"format": "fluxr-project-v1", "rustflags": [], "files": [
            dict(source="main.fluxr", output="src/main.rs", mode="source", executable=False),
            dict(source="Cargo.toml", output="Cargo.toml", mode="copy", executable=False),
            dict(source="Cargo.lock", output="Cargo.lock", mode="copy", executable=False)]}))
        self.output = self.root / "output"

    def project(self, source):
        (self.source / "main.fluxr").write_bytes(source)

    def arguments(self):
        return ["build", str(self.manifest), str(self.output), "--compiler", str(self.compiler),
                "--target-dir", str(self.root / "target"), "--logs", str(self.root / "logs"), "--timeout", "10"]

    def test_shared_corpus_project_admission_and_diagnostics_without_python_checked_parser(self):
        # If any authoritative path accidentally uses the old grammar, fail.
        with mock.patch.object(fluxr.SourceParser, "document", side_effect=AssertionError("duplicated checked parser")):
            for case, source in corpus():
                with self.subTest(case=case["name"]):
                    self.project(source)
                    if case["accepted"]:
                        document = self.frontend.check([(case["name"], source)])[0]
                        report = fluxr.load_project(self.manifest, require_checked=True, check_only=True, compiler=self.compiler)
                        self.assertEqual(document.status, "checked")
                        self.assertEqual(document.metadata["exports"], report["documents"][0]["exports"])
                        self.assertEqual(document.native_digest, report["documents"][0]["native_digest"])
                    else:
                        with self.assertRaises(fluxr.FrontendError) as direct:
                            self.frontend.check([("main.fluxr", source)])
                        with self.assertRaises(fluxr.NativeError) as project:
                            fluxr.load_project(self.manifest, require_checked=True, check_only=True, compiler=self.compiler)
                        self.assertEqual(direct.exception.diagnostic, getattr(project.exception, "diagnostic", None))
                    self.assertFalse(self.output.exists())
                    self.assertEqual(sorted(p.name for p in self.source.iterdir()), ["Cargo.lock", "Cargo.toml", "main.fluxr", "project.json"])

    def test_supplied_compiler_check_has_no_cargo_or_rustc_command(self):
        self.project(b"fluxr 1\npub main 0 int ret 1")
        real_popen = subprocess.Popen
        commands = []
        def capture(command, *args, **kwargs):
            commands.append(command)
            self.assertEqual(command, [str(self.compiler), "frontend-json"])
            return real_popen(command, *args, **kwargs)
        with mock.patch.object(fluxr.subprocess, "Popen", side_effect=capture), redirect_stdout(io.StringIO()) as output:
            self.assertEqual(fluxr.main(["check", str(self.manifest), "--compiler", str(self.compiler)]), 0)
        self.assertEqual(len(commands), 2)  # handshake plus batch check
        self.assertEqual(json.loads(output.getvalue())["status"], "checked")

    def test_native_framing_and_exact_source_receipt(self):
        for case, source in corpus():
            if case["name"] != "native-boundaries": continue
            doc = self.frontend.check([("native", source)])[0]
            legacy = fluxr.parse_source(source)
            self.assertEqual(doc.native_spans, legacy.native_spans)
            self.assertEqual(doc.native_digest, legacy.native_digest)
            self.assertEqual(doc.native, legacy.native)
            self.assertEqual(doc.metadata["source"]["revision"], fluxr.sha(source))
            for key, value in [("native_digest", "0" * 64), ("native_spans", [{"start": 8, "end": 9}]),
                               ("source", {"document": "native", "revision": "0" * 64})]:
                broken = copy.deepcopy(doc.metadata); broken[key] = value
                with self.subTest(key=key), self.assertRaises(fluxr.NativeError):
                    fluxr.authoritative_document(source, "native", broken)

    def test_transport_timeout_nonzero_malformed_truncated_and_oversized(self):
        for script, message in [
            ("import time; time.sleep(2)", "timeout"),
            ("raise SystemExit(7)", "exited 7"),
            ("import sys; sys.stdout.buffer.write(b'x' * (2*1024*1024+1))", "oversized"),
            ("import sys; sys.stderr.buffer.write(b'x' * 65537)", "oversized"),
        ]:
            with self.subTest(message=message), self.assertRaisesRegex(fluxr.FrontendError, message):
                fluxr.compiler_exchange([sys.executable, "-B", "-c", script], b"{}", .1 if message == "timeout" else 10)
        for raw in [b"{", b"not json", b'{}', b'[]', b'{"protocol":1,"protocol":1}', b'{"x":NaN}',
                    b'[' * 2000 + b'0' + b']' * 2000]:
            with self.subTest(raw=raw), mock.patch.object(fluxr, "compiler_exchange", return_value=raw), self.assertRaises(fluxr.FrontendError):
                fluxr.Frontend(self.compiler)

    def test_frontend_failures_leave_previous_output_untouched(self):
        self.project(b"fluxr 1\npub main 0 int ret 1")
        self.output.mkdir(); marker = self.output / "last-valid"; marker.write_bytes(b"valid output")
        for error in [fluxr.FrontendError("frontend transport: timeout"), fluxr.FrontendError("frontend transport: nonzero"),
                      fluxr.FrontendError("frontend transport: malformed/truncated/oversized"),
                      fluxr.FrontendError("frontend transport: wrong source digest")]:
            with self.subTest(error=error), mock.patch.object(fluxr, "compiler_exchange", side_effect=error), \
                 mock.patch.object(fluxr, "run_logged", side_effect=AssertionError("Cargo started")), redirect_stderr(io.StringIO()):
                self.assertEqual(fluxr.main(self.arguments()), 2)
            self.assertEqual(marker.read_bytes(), b"valid output")
            self.assertEqual(list(self.output.iterdir()), [marker])

    def test_aot_export_mismatch_and_transport_failure_reject_before_output(self):
        self.project(b"fluxr 1\npub main 0 int ret 1")
        real_exchange = fluxr.compiler_exchange
        for failure in ["exports", "digest", "timeout", "nonzero", "truncated", "oversized"]:
            def exchange(command, data, timeout):
                if command[1] == "frontend-json": return real_exchange(command, data, timeout)
                if failure in {"timeout", "nonzero", "oversized"}: raise fluxr.FrontendError("frontend transport: " + failure)
                if failure == "truncated": return b"{"
                return json.dumps({"language_version": 1, "compiler_contract": fluxr.FRONTEND_CONTRACT,
                                   "source_sha256": "0"*64 if failure == "digest" else fluxr.sha((self.source/"main.fluxr").read_bytes()),
                                   "exports": []}).encode()
            arguments = self.arguments(); arguments[arguments.index("--logs")+1] += "-" + failure
            with self.subTest(failure=failure), mock.patch.object(fluxr, "compiler_exchange", side_effect=exchange), \
                 mock.patch.object(fluxr, "run_logged", side_effect=AssertionError("Cargo started")), redirect_stderr(io.StringIO()):
                self.assertEqual(fluxr.main(arguments), 2)
            self.assertFalse(self.output.exists())

    def test_legacy_projection_is_unchecked_and_required_semantic_gate_cannot_be_bypassed(self):
        source = b"fluxr 1\npub main 0 int ret true"
        self.project(source)
        doc = fluxr.parse_source(source)
        self.assertEqual(doc.status, "unchecked")
        project = fluxr.load_project(self.manifest)
        self.assertEqual(project.receipt["admission"]["status"], "unchecked")
        self.assertIn(b"::fluxr::program!", project.files["src/main.rs"])
        with self.assertRaisesRegex(fluxr.NativeError, "authoritative checked admission"):
            fluxr.compile_checked_bindings(project, self.root, self.root/"target", self.root/"logs", SimpleNamespace(), {})
        with redirect_stderr(io.StringIO()): self.assertEqual(fluxr.main(self.arguments()), 2)
        self.assertFalse(self.output.exists())
        with mock.patch.dict(os.environ, {}, clear=True), self.assertRaisesRegex(fluxr.FrontendError, "supply --compiler"):
            fluxr.Frontend()

    def test_contract_and_metadata_mismatches_reject(self):
        contract = self.frontend.request("contract", [])
        bad_limits = {**fluxr.FRONTEND_LIMITS, "diagnostics": True}
        for field, value in [("protocol", 2), ("compiler_contract", "old"), ("diagnostic_schema", 0),
                             ("status", "unchecked"), ("limits", bad_limits)]:
            wrong = copy.deepcopy(contract); wrong[field] = value
            with self.subTest(field=field), mock.patch.object(fluxr, "compiler_exchange", return_value=json.dumps(wrong).encode()), self.assertRaises(fluxr.FrontendError):
                fluxr.Frontend(self.compiler)
        source = b"fluxr 1\npub main 0 int ret 1"
        metadata = self.frontend.check([("a", source)])[0].metadata
        for field, value in [("source", {"document":"a","revision":"0"*64}), ("exports", {"bad": [[], "made_up"]})]:
            wrong = copy.deepcopy(metadata); wrong[field] = value
            with self.subTest(field=field), self.assertRaises(fluxr.FrontendError):
                fluxr.authoritative_document(source, "a", wrong)


if __name__ == "__main__": unittest.main()
