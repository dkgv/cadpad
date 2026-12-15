import copy
import json
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "procedural-eval"))
import run as harness

ROOT = Path(__file__).resolve().parents[2]


class ProceduralEvalTests(unittest.TestCase):
    def test_corpus_and_followups_cover_the_required_cases(self):
        cases = harness.load_jsonl(harness.DEFAULT_CASES)
        self.assertGreaterEqual(len(cases), 8)
        for case in cases:
            self.assertTrue(case["prompt"])
            self.assertTrue(case["allowed_owners"])
            self.assertTrue(case["must_not_change"])
        followups = harness.load_jsonl(harness.DEFAULT_FOLLOWUPS)
        self.assertEqual(
            {item["id"] for item in followups},
            {
                "seven_to_nine_blades",
                "one_independent_occurrence",
                "custom_thread",
                "mesh_repair",
                "failed_reference",
            },
        )
        for item in followups:
            self.assertTrue(item["untrusted_inputs_are_data"])
            self.assertTrue(item["untrusted_inputs"])

    def test_native_patch_edits_touch_only_allowed_owners(self):
        fixtures = ROOT / "fixtures" / "procedural"
        rotor = json.loads((fixtures / "rotor.cadpad").read_text())
        after = harness.apply_mock_native_patch(
            {"id": "rotor_blade_count_7_to_9"}, rotor
        )
        owners = harness.diff_owners(rotor, after)
        self.assertEqual(owners, ["parameter:blade_count"])
        self.assertEqual(after["parameters"]["blade_count"]["value"], 9)

        two = json.loads((fixtures / "two_instances.cadpad").read_text())
        after = harness.apply_mock_native_patch(
            {"id": "two_instances_make_independent"}, two
        )
        owners = harness.diff_owners(two, after)
        self.assertIn("occurrence:occ:right", owners)
        self.assertIn("part:part:spacer_right", owners)
        self.assertNotIn("part:part:spacer", owners)
        self.assertNotIn("occurrence:occ:left", owners)

    def test_mock_record_schema_and_budget_exhaustion(self):
        case = {
            "id": "rotor_bore_change",
            "fixture": "rotor.cadpad",
            "prompt": "Make the bore 10 mm.",
            "allowed_owners": ["parameter:bore"],
            "must_not_change": ["part:hub"],
            "expected_metric": {"kind": "parameter"},
            "arms": ["native_patch"],
        }
        record = harness.evaluate_case(
            case,
            "native_patch",
            {"name": "tight", "max_turns": 2, "max_tokens": 4000},
            0,
            ROOT / "fixtures" / "procedural",
        )
        for key in ("schema", "run_id", "first_pass", "final_geometry", "edit_preservation", "tokens", "latency_ms", "repair_count", "outcome"):
            self.assertIn(key, record)
        self.assertEqual(record["schema"], "cadproc/1")
        exhausted = harness.evaluate_case(
            case,
            "native_patch",
            {"name": "tiny", "max_turns": 1, "max_tokens": 1},
            0,
            ROOT / "fixtures" / "procedural",
        )
        self.assertEqual(exhausted["outcome"], "budget_exhausted")


if __name__ == "__main__":
    unittest.main()
