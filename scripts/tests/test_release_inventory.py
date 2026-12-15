import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from release_inventory import inventory, verify_signed_inventory


class ReleaseInventoryTests(unittest.TestCase):
    def _build_fixture(self, root: Path) -> None:
        occt = root / "worker/native/occt"
        occt.mkdir(parents=True)
        for i in range(27):
            lib = occt / f"libTK{i:02d}.7.8.1.dylib"
            lib.write_bytes(f"dylib-{i}".encode())
            lib.chmod(0o755)
        for helper in ("worker/native/cadpad-native-worker", "cadpad-worker-guard", "mcp/cadpad-mcp"):
            p = root / helper
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(f"helper-{helper}".encode())
            p.chmod(0o755)
        notices = root / "third-party/occt/LICENSE.txt"
        notices.parent.mkdir(parents=True, exist_ok=True)
        notices.write_text("OCCT LGPL notice\n")

    def test_accepts_27_signed_libraries_and_3_helpers_with_unchanged_data(self):
        with tempfile.TemporaryDirectory() as tmp:
            pre = Path(tmp) / "pre"
            post = Path(tmp) / "post"
            self._build_fixture(pre)
            self._build_fixture(post)
            expected = inventory(pre)
            # Simulate signing changing Mach-O bytes on all 27 dylibs and 3 helpers.
            for p in post.rglob("*.dylib"):
                p.write_bytes(p.read_bytes() + b"\x00signed")
            for helper in ("worker/native/cadpad-native-worker", "cadpad-worker-guard", "mcp/cadpad-mcp"):
                hp = post / helper
                hp.write_bytes(hp.read_bytes() + b"\x00signed")
            actual = inventory(post)
            summary = verify_signed_inventory(expected, actual, post, signature_verifier=lambda _p: None)
            self.assertEqual(summary["signed_libraries"], 27)
            self.assertEqual(summary["signed_helpers"], 3)
            self.assertEqual(summary["changed_signed_hashes"], 30)
            self.assertEqual(summary["unsigned_verified"], 1)

    def test_rejects_changed_helper_with_invalid_signature(self):
        with tempfile.TemporaryDirectory() as tmp:
            pre = Path(tmp) / "pre"
            post = Path(tmp) / "post"
            self._build_fixture(pre)
            self._build_fixture(post)
            expected = inventory(pre)
            tampered = post / "mcp/cadpad-mcp"
            tampered.write_bytes(b"tampered-mcp")
            actual = inventory(post)

            def fail_on_tampered(path: Path) -> None:
                if path == tampered:
                    raise RuntimeError("Code signature verification failed for cadpad-mcp")

            with self.assertRaisesRegex(RuntimeError, "cadpad-mcp"):
                verify_signed_inventory(expected, actual, post, signature_verifier=fail_on_tampered)

    def test_rejects_changed_data_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            pre = Path(tmp) / "pre"
            post = Path(tmp) / "post"
            self._build_fixture(pre)
            self._build_fixture(post)
            expected = inventory(pre)
            (post / "third-party/occt/LICENSE.txt").write_text("tampered notice\n")
            actual = inventory(post)
            with self.assertRaisesRegex(RuntimeError, "Unsigned runtime resource changed"):
                verify_signed_inventory(expected, actual, post, signature_verifier=lambda _p: None)

    def test_rejects_missing_library(self):
        with tempfile.TemporaryDirectory() as tmp:
            pre = Path(tmp) / "pre"
            post = Path(tmp) / "post"
            self._build_fixture(pre)
            self._build_fixture(post)
            expected = inventory(pre)
            (post / "worker/native/occt/libTK00.7.8.1.dylib").unlink()
            actual = inventory(post)
            with self.assertRaisesRegex(RuntimeError, "Missing runtime resource"):
                verify_signed_inventory(expected, actual, post, signature_verifier=lambda _p: None)


if __name__ == "__main__":
    unittest.main()
