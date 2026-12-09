"""Regeneration contract checks; all mutations occur in a disposable copy."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class GeneratorTests(unittest.TestCase):
    def test_reproducibility_and_stale_file_detection(self):
        with tempfile.TemporaryDirectory(prefix="fluxr-game-api-") as temp:
            root = Path(temp)
            (root / "tools").mkdir()
            (root / "schemas").mkdir()
            shutil.copyfile(ROOT / "tools/generate_game_api.py", root / "tools/generate_game_api.py")
            shutil.copyfile(ROOT / "schemas/game-api-v1.json", root / "schemas/game-api-v1.json")
            def run(*args):
                return subprocess.run([sys.executable, "-B", str(root / "tools/generate_game_api.py"), *args], capture_output=True, text=True)
            self.assertEqual(run().returncode, 0)
            artifacts = ["src/game_api/generated.rs", "docs/game-api-v1/bindings.fluxr", "docs/game-api-v1/example.fluxr", "docs/game-api-v1/catalog.json", "docs/game-api-v1/generated.md"]
            for name in artifacts:
                path = root / name
                self.assertEqual(path.read_bytes(), (ROOT / name).read_bytes())
                path.write_bytes(path.read_bytes() + b"stale\n")
                stale = run("--check")
                self.assertNotEqual(stale.returncode, 0)
                self.assertIn(name, stale.stderr)
                self.assertEqual(run().returncode, 0)
            self.assertEqual(run("--check").returncode, 0)

    def test_catalog_has_all_profile_contracts(self):
        schema = json.loads((ROOT / "schemas/game-api-v1.json").read_text())
        self.assertEqual(len(schema["services"]),26)
        lookup = next(service for service in schema["services"] if service["name"] == "game_asset_lookup")
        self.assertEqual(lookup["params"], [{"name": "asset_id", "type": "uint"}])
        self.assertEqual(lookup["result"], {"name": "asset", "type": "uint", "handle": "Asset"})
        self.assertEqual((lookup["effect"], lookup["permission"]), ("Snapshot", "assets"))
        for service in schema["services"]:
            self.assertEqual(len(service["params"]),len(service["example"]))
            self.assertTrue(service["permission"])
            self.assertTrue(service["behavior"])
        self.assertEqual(schema["fixture_state"][0]["handle"],"Entity")
        self.assertNotIn("handle",schema["fixture_state"][1])


if __name__ == "__main__":
    unittest.main()
