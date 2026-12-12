"""The unchecked project projection retains type codes and exact native spans."""
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import fluxr


class TypeCodes(unittest.TestCase):
    def test_code_pairs_and_native_span(self):
        for name in ("mix", "route"):
            source = (ROOT / f"benchmarks/unified-codes-v1/{name}.after.fluxr").read_bytes()
            doc = fluxr.parse_source(source + b"rust 4\nitem")
            self.assertEqual(doc.checked, source[8:].strip())
            self.assertEqual(doc.native_spans, [(len(source), len(source) + 11)])
        fluxr.parse_source(b"fluxr 1\ninputs @blli k v rec R @iu a b pub ping @v ret host ping @v")

    def test_invalid_shapes(self):
        for text in ["pub a @ ret 1", "pub a @q ret 1", "pub a @il x ret x",
                     "pub a @i ret host f @ii", "inputs @l a", "rec R @ x",
                     "pub a @" + "i" * 258 + " " + "x " * 257 + "ret 1",
                     "pub a @" + "l" * 32 + "i ret 1"]:
            with self.subTest(text=text[:40]), self.assertRaises(fluxr.NativeError):
                fluxr.parse_source(("fluxr 1\n" + text).encode())


if __name__ == "__main__":
    unittest.main()
