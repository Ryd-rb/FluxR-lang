"""Adversarial qualification-driver tests; never image or screenshot tests."""
import copy
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
from qualify_game_product import bounded, fixture_contract, read, require_process, sha, validate_record, write


class Harness(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        self.manifest = dict(endpoint=["bootstrap", "eof-shutdown"], fixtures=["provider"], rendered=["actual-render"])
        self.record = dict(schema="fluxr-game-product-v1", status="passed", profile="headless",
            identity=dict(run_id="fresh", source_commit="source", source_inventory_sha256="pending", host_sha256="binary", target="windows"),
            outcomes=[], commands=[], device_gate="unexecuted", completion=dict(run_id="fresh", scenario_count=3, terminal=True))
        (self.directory / "command.log").write_text("real command result fixture\n")
        self.record["commands"].append(dict(command=["fixture"],exit_code=0,terminal="exited",log="command.log",log_sha256=sha(self.directory/"command.log")))
        write(self.directory / "source-inventory.json", {"game.fluxr": "source hash"})
        self.record["identity"]["source_inventory_sha256"] = sha(self.directory / "source-inventory.json")
        for scenario in ["bootstrap", "eof-shutdown", "provider"]:
            path = self.directory / (scenario + ".json")
            write(path, dict(status="passed", run_id="fresh", scenario=scenario,
                             host_pid=10, creation_filetime=20, host_sha256="binary"))
            self.record["outcomes"].append(dict(scenario=scenario, status="passed", run_id="fresh",
                evidence=path.name, evidence_sha256=sha(path)))
        self.endpoint = dict(run_id="fresh", host_sha256="binary", process_starts=[dict(pid=10, creation_filetime=20)],
            process=dict(exit_code=0, verified_single_process=True, active_processes=0, total_processes=1,
                         digest_unchanged=True, guard_failed=False, pid=10, creation_filetime=20,
                         sha256_before="binary", sha256_after="binary"))
        write(self.directory / "endpoint-result.json", self.endpoint)

    def validate(self, record=None):
        return validate_record(record or self.record, self.directory, self.manifest)

    def test_complete_record(self):
        self.assertTrue(self.validate())

    def test_current_mode_cannot_satisfy_historical_manifest(self):
        self.record["identity"]["qualification_mode"] = "current-host"
        with self.assertRaises(ValueError):
            self.validate()

    def test_missing_duplicate_stale_and_extra_scenarios_fail(self):
        for change in [lambda r:r["outcomes"].pop(),
                       lambda r:r["outcomes"].append(r["outcomes"][0]),
                       lambda r:r["outcomes"][0].update(run_id="old"),
                       lambda r:r["outcomes"][0].update(scenario="unknown"),
                       lambda r:r["outcomes"][0].update(status="skipped")]:
            r=copy.deepcopy(self.record);change(r)
            with self.assertRaises((ValueError, KeyError)):self.validate(r)

    def test_missing_completion_or_identity_fails(self):
        for key in ["run_id", "source_commit", "source_inventory_sha256", "host_sha256", "target"]:
            r=copy.deepcopy(self.record);r["identity"].pop(key)
            with self.assertRaises((ValueError, KeyError)):self.validate(r)
        for completion in [None, dict(run_id="old",scenario_count=3,terminal=True), dict(run_id="fresh",scenario_count=3,terminal=False)]:
            r=copy.deepcopy(self.record);r["completion"]=completion
            with self.assertRaises(ValueError):self.validate(r)

    def test_corrupt_missing_and_duplicate_evidence_fail(self):
        for evidence in ["missing.json", "../outside.json", ""]:
            r=copy.deepcopy(self.record);r["outcomes"][0]["evidence"]=evidence
            with self.assertRaises((ValueError, OSError)):self.validate(r)
        r=copy.deepcopy(self.record)
        r["outcomes"][1].update(evidence=r["outcomes"][0]["evidence"], evidence_sha256=r["outcomes"][0]["evidence_sha256"])
        with self.assertRaises(ValueError):self.validate(r)
        (self.directory / "bootstrap.json").write_text("{}")
        with self.assertRaises(ValueError):self.validate()

    def test_restart_compiler_nonzero_unknown_and_unretired_process_fail(self):
        changes=[dict(exit_code=1),dict(total_processes=2),dict(active_processes=1),
                 dict(verified_single_process=False),dict(guard_failed=True),dict(digest_unchanged=False),
                 dict(sha256_after="replacement"),dict(pid=99),dict(creation_filetime=99)]
        for change in changes:
            endpoint=copy.deepcopy(self.endpoint);endpoint["process"].update(change)
            (self.directory / "endpoint-result.json").write_text(json.dumps(endpoint))
            with self.assertRaises(ValueError):self.validate()
        endpoint=copy.deepcopy(self.endpoint);endpoint["process_starts"].append(endpoint["process_starts"][0])
        (self.directory / "endpoint-result.json").write_text(json.dumps(endpoint))
        with self.assertRaises(ValueError):self.validate()

    def test_zero_exit_is_not_fixture_evidence(self):
        inventory="one: test\ntwo: test\n\n2 tests, 0 benchmarks\n"
        valid="running 2 tests\ntest one ... ok\ntest two ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0s\n"
        self.assertEqual(fixture_contract(valid,inventory),["one","two"])
        for text in ["", "passed", valid.replace("two ... ok","two ... ignored"),
                     valid.replace("0 ignored","1 ignored"), valid+"test one ... ok\n"]:
            with self.assertRaises(ValueError):fixture_contract(text,inventory)

    def test_rendered_gate_cannot_silently_skip_device(self):
        self.record["profile"]="rendered"
        with self.assertRaises(ValueError):self.validate()

    def test_missing_commands_wrong_host_and_corrupt_logs_fail(self):
        r=copy.deepcopy(self.record);r["commands"]=[]
        with self.assertRaises(ValueError):self.validate(r)
        path=self.directory / "bootstrap.json"
        row=read(path);row["host_pid"]=999;path.write_text(json.dumps(row))
        r=copy.deepcopy(self.record);r["outcomes"][0]["evidence_sha256"]=sha(path)
        with self.assertRaises(ValueError):self.validate(r)
        (self.directory / "command.log").write_text("corrupted")
        with self.assertRaises(ValueError):self.validate()

    def test_consumer_expected_binary_source_profile_and_target(self):
        binary=self.directory/"other.exe";binary.write_bytes(b"not the qualified executable")
        with self.assertRaises(ValueError):validate_record(self.record,self.directory,self.manifest,host=binary)
        for expected in [dict(source_commit="wrong"),dict(target="other"),dict(profile="rendered"),dict(scenario_manifest_sha256="stale")]:
            with self.assertRaises(ValueError):validate_record(self.record,self.directory,self.manifest,expected=expected)

    def test_reparse_component_rejected_before_resolution_or_open(self):
        # Windows junctions need no is_symlink() flag. Mock lstat attributes
        # so this contract does not need machine symlink privileges or fixtures.
        actual=os.lstat
        def reparse(path, *args, **kwargs):
            if Path(path).name == self.directory.name:
                return SimpleNamespace(st_mode=0o040755,st_file_attributes=0x400)
            return actual(path,*args,**kwargs)
        with patch("qualify_game_product.os.lstat",side_effect=reparse), patch.object(Path,"resolve",side_effect=AssertionError("followed link before validation")):
            with self.assertRaisesRegex(ValueError,"reparse"):self.validate()

    def test_duplicate_json_keys_rejected(self):
        path=self.directory / "duplicate.json";path.write_text('{"status":"failed","status":"passed"}')
        with self.assertRaises(ValueError):read(path)

    def test_real_process_crash_false_success_timeout_and_overflow(self):
        for name,code,timeout,limit in [
                ("false-success", "print('passed')", 5, 1024),
                ("crash", "raise SystemExit(7)", 5, 1024),
                ("timeout", "import time; time.sleep(10)", .1, 1024),
                ("overflow", "print('x'*4096)", 5, 128)]:
            row=bounded([sys.executable,"-B","-c",code],self.directory / (name+".log"),timeout=timeout,limit=limit)
            if name=="false-success":
                require_process(row)
                with self.assertRaises(ValueError):fixture_contract((self.directory/row["log"]).read_text(),"required: test\n")
            else:
                with self.assertRaises(ValueError):require_process(row)
        self.assertEqual(row["terminal"],"output_limit")

    def test_scoped_child_environment_preserves_empty_parent_values(self):
        before=dict(os.environ)
        row=bounded([sys.executable,"-B","-c","import os; assert os.environ['PRODUCT_FIXTURE_ONLY']=='yes'; assert os.environ['PRODUCT_EMPTY_VALUE']==''"],
                    self.directory/"environment.log",env=dict(PRODUCT_FIXTURE_ONLY="yes",PRODUCT_EMPTY_VALUE=""))
        require_process(row)
        self.assertEqual(dict(os.environ),before)

    def test_downstream_cli_failure_is_nonzero(self):
        # A standalone CI step really exits nonzero for missing/false records.
        path=self.directory / "product.json";write(path,dict(status="passed"))
        binary=self.directory/"host.exe";binary.write_bytes(b"fixture")
        result=subprocess.run([sys.executable,"-B",ROOT/"tools/qualify_game_product.py","verify",path,
            "--host",binary,"--expected-source-commit","source","--expected-target","windows",
            "--expected-profile","headless","--expected-manifest-sha256",sha(ROOT/"tests/game_product/scenarios.json")],capture_output=True)
        self.assertEqual(result.returncode,1)
        self.assertIn(b"qualification rejected",result.stderr)


if __name__ == "__main__":
    unittest.main()
