import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from release_review import check, template


def valid_review():
    review = template()
    review.update({
        "version": "0.1.0",
        "tag": "v0.1.0",
        "revision": "a" * 40,
        "platform": "macOS 27 arm64",
        "owner": "release-owner",
        "artifacts": [{
            "path": "Cadpad-0.1.0-macos-arm64.dmg",
            "sha256": "b" * 64,
            "signed": True,
            "notarized": False,
            "owner": "release-owner",
        }],
        "signed_offline_run": {
            "name": "U12 offline signed run",
            "status": "passed",
            "signed": True,
            "offline": True,
            "controls_only": True,
            "revision": "a" * 40,
            "owner": "qa-owner",
            "evidence": "evidence/u12.json",
        },
        "rollback_test": {
            "status": "passed",
            "generation_disabled_readable": True,
            "source_readable": True,
            "last_valid_preserved": True,
            "owner": "qa-owner",
            "evidence": "evidence/rollback.json",
        },
        "benchmarks": {
            "record": "scripts/benchmarks/native-baseline.json",
            "sha256": "c" * 64,
            "budgets_met": {"cold_p95_under_8000ms": True},
            "owner": "perf-owner",
        },
        "known_exclusions": ["no notarization yet"],
        "owners": {"native": "core-owner", "release": "release-owner"},
        "gates": {
            "no_data_loss": True,
            "no_silent_reference_change": True,
            "no_stale_export": True,
            "release_hold_rechecked": True,
        },
    })
    return review


class ReleaseReviewTests(unittest.TestCase):
    def test_complete_review_passes(self):
        self.assertEqual(check(valid_review()), [])

    def test_missing_artifacts_or_blocked_gates_fail(self):
        review = valid_review()
        review["artifacts"] = []
        self.assertTrue(any("artifacts" in problem for problem in check(review)))
        review = valid_review()
        review["gates"]["no_data_loss"] = False
        self.assertTrue(any("no_data_loss" in problem for problem in check(review)))
        review = valid_review()
        review["rollback_test"]["last_valid_preserved"] = False
        self.assertTrue(any("last_valid_preserved" in problem for problem in check(review)))


if __name__ == "__main__":
    unittest.main()
