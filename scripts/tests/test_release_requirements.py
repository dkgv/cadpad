import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from check_release_requirements import DEFAULT_MANIFEST, check_resources, validate_manifest


class ReleaseRequirementsTests(unittest.TestCase):
    def test_manifest_distinguishes_runtime_from_build_tools(self):
        manifest = json.loads(DEFAULT_MANIFEST.read_text())
        self.assertEqual(validate_manifest(manifest), [])
        for entry in manifest["shipped_runtime"]:
            self.assertFalse(entry["requires_python"])
            self.assertFalse(entry["requires_node"])
        self.assertFalse(manifest["native_offline_requirements"]["python_runtime"])
        self.assertFalse(manifest["native_offline_requirements"]["node_runtime"])

    def test_native_only_resources_reject_python_or_node_runtime(self):
        manifest = json.loads(DEFAULT_MANIFEST.read_text())
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "worker/native/occt").mkdir(parents=True)
            (root / "mcp").mkdir()
            (root / "third-party/occt").mkdir(parents=True)
            (root / "third-party/rust").mkdir(parents=True)
            (root / "third-party/nlohmann").mkdir(parents=True)
            for entry in manifest["shipped_runtime"]:
                path = root / entry["path"]
                if path.suffix:
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(b"x")
                else:
                    path.mkdir(parents=True, exist_ok=True)
            self.assertEqual(check_resources(root, manifest, True), [])
            (root / "node_modules").mkdir()
            (root / "node_modules/evil.js").write_text("x")
            problems = check_resources(root, manifest, True)
            self.assertTrue(any("node_modules" in problem for problem in problems))


if __name__ == "__main__":
    unittest.main()
