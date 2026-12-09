"""Executable selection and failure contracts for current native CI coverage."""
from __future__ import annotations

import fnmatch
from pathlib import Path
import re
import sys
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import verify_checkout as driver


class CoverageTests(unittest.TestCase):
    def test_overlay_http_suite_is_selected_on_every_portable_python_plan(self):
        for profile in ("debug", "python", "full"):
            with self.subTest(profile=profile):
                checks, skipped = driver.profile_checks(ROOT, profile)
                selected = [check for check in checks if check.name == "overlay-server"]
                self.assertEqual(len(selected), 1)
                self.assertEqual(selected[0].argv,
                                 (sys.executable, "-m", "tools.run_python_suite", "tools/tests", "test_overlay_web.py"))
                self.assertFalse(any(item["name"] == "overlay-server" for item in skipped))

    def test_application_host_dependency_diffs_select_actual_pr_path_filter(self):
        workflow = (ROOT / ".github/workflows/application-host.yml").read_text()
        pr = workflow.split("  pull_request:\n", 1)[1].split("permissions:", 1)[0]
        patterns = re.findall(r"^      - '([^']+)'$", pr, re.MULTILINE)
        self.assertTrue(patterns)
        for diff, expected in [
            (["src/native_runtime/canvas.rs"], True),
            (["Cargo.lock"], True),
            (["Cargo.toml"], True),
            (["rust-toolchain.toml"], True),
            ([".cargo/config.toml"], True),
            (["crates/fluxr-entry/src/lib.rs"], True),
            (["crates/fluxr-app-host/src/lib.rs"], True),
            (["crates/fluxr-app-host/Cargo.lock"], True),
            (["crates/fluxr-win32/Cargo.lock"], True),
            (["docs/native-runtime-ci.md"], False),
        ]:
            with self.subTest(diff=diff):
                self.assertEqual(any(fnmatch.fnmatchcase(path, pattern)
                                     for path in diff for pattern in patterns), expected)
        # Audit the real path-dependency closure, not just fixture filenames.
        packages = {"crates/fluxr-app-host", "crates/fluxr-win32", ".", "crates/fluxr-entry"}
        for package in packages:
            manifest = ROOT / package / "Cargo.toml"
            parsed = tomllib.loads(manifest.read_text())
            groups = [parsed.get("dependencies", {})]
            groups.extend(target.get("dependencies", {}) for target in parsed.get("target", {}).values())
            for group in groups:
                for dep in group.values():
                    if isinstance(dep, dict) and "path" in dep:
                        relative = (manifest.parent / dep["path"]).resolve().relative_to(ROOT).as_posix() or "."
                        self.assertIn(relative, packages, "new path dependency requires trigger inventory review")

    def test_native_profiles_preserve_compile_and_execution_boundaries(self):
        checks, skipped = driver.profile_checks(ROOT, "native-runtime")
        self.assertFalse(skipped)
        self.assertEqual([c.name for c in checks], ["native-runtime-inventory", "native-runtime-tests"])
        self.assertTrue(all("native-runtime" in c.argv and c.argv[1] == "test" for c in checks))
        self.assertTrue(all("--ignored" not in c.argv for c in checks))
        render, _ = driver.profile_checks(ROOT, "native-runtime-render")
        self.assertEqual(render[-1].required_marker, driver.SMOKE_MARKER)
        self.assertIn("--exact", render[-1].argv)
        self.assertIn("--ignored", render[-1].argv)
        compile_checks, _ = driver.profile_checks(ROOT, "all-features")
        self.assertEqual(compile_checks[0].scope, "compile_check_only")
        self.assertEqual(compile_checks[0].argv[1], "check")
        self.assertTrue((ROOT / "tests/native_runtime_smoke/fixture.rs").is_file())

    def run_fixture(self, source, **contracts):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "fixture.log"
            check = driver.Check("fixture", (sys.executable, "-c", source), "gate_fixture", **contracts)
            result = driver.run_check(check, ROOT, log, 2, 4096)
            self.assertTrue(log.is_file())
            self.assertIn("sha256", result)
            return result

    def test_smoke_injected_failure_cannot_pass_even_with_completion_marker(self):
        result = self.run_fixture(f"print({driver.SMOKE_MARKER!r});raise SystemExit(7)",
                                  required_marker=driver.SMOKE_MARKER)
        self.assertEqual(result["terminal"], "failed")
        self.assertEqual(result["exit_code"], 7)

    def test_fake_success_without_completion_marker_fails(self):
        result = self.run_fixture("print('test result: ok. 1 passed;')", required_marker=driver.SMOKE_MARKER)
        self.assertEqual(result["terminal"], "failed")
        self.assertIn("required render completion marker absent", result["contract_errors"])

    def test_marker_without_completed_test_fails(self):
        result = self.run_fixture(f"print({driver.SMOKE_MARKER!r})", required_marker=driver.SMOKE_MARKER)
        self.assertEqual(result["terminal"], "failed")

    def test_zero_selected_native_tests_cannot_pass_inventory_or_execution(self):
        for contract in ("inventory_prefix", "executed_prefix"):
            with self.subTest(contract=contract):
                result = self.run_fixture("print('0 tests')", **{contract: "native_runtime::"})
                self.assertEqual(result["terminal"], "failed")

    def test_missing_fixture_preserves_launch_failure_and_log(self):
        with tempfile.TemporaryDirectory() as directory:
            check = driver.Check("missing", (str(Path(directory) / "absent"),), "window_render_execution",
                                 required_marker=driver.SMOKE_MARKER)
            log = Path(directory) / "missing.log"
            result = driver.run_check(check, ROOT, log, 2, 4096)
            self.assertEqual(result["terminal"], "launch_error")
            self.assertTrue(result["launch_error"])
            self.assertTrue(log.is_file())

    def test_completed_native_inventory_and_execution_are_retained(self):
        result = self.run_fixture("print('native_runtime::fixture: test')", inventory_prefix="native_runtime::")
        self.assertEqual(result["terminal"], "passed")
        self.assertEqual(result["selected_tests"], ["native_runtime::fixture"])
        result = self.run_fixture("print('test native_runtime::fixture ... ok')", executed_prefix="native_runtime::")
        self.assertEqual(result["terminal"], "passed")
        self.assertEqual(result["selected_tests"], ["native_runtime::fixture"])
        result = self.run_fixture(f"print({driver.SMOKE_MARKER!r}); print('test result: ok. 1 passed;')",
                                  required_marker=driver.SMOKE_MARKER)
        self.assertEqual(result["terminal"], "passed")


if __name__ == "__main__":
    unittest.main()
