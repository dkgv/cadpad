import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from log_hygiene import violations


class LogHygieneTests(unittest.TestCase):
    def test_clean_measured_message_passes(self):
        self.assertEqual(violations("Radius 2.5 mm is too small for this face"), [])

    def test_stack_traces_source_and_vertices_are_violations(self):
        self.assertTrue(violations("Traceback (most recent call last):\n  File \"model.py\", line 3"))
        self.assertTrue(violations("def build(context):\n    return 1"))
        self.assertTrue(violations("vertices: [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]"))
        self.assertTrue(violations("cad.emit('f', 'box', {})"))


if __name__ == "__main__":
    unittest.main()
