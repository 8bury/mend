"""Unit tests for pure helpers in scripts/train/mistral_dataset.py."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import mistral_dataset as md


class TestMistralDatasetHelpers(unittest.TestCase):
    def test_strip_coedit_prefix(self) -> None:
        self.assertEqual(
            md._strip_coedit_prefix("Remove all grammatical errors from this text: He go home."),
            "He go home.",
        )
        self.assertEqual(
            md._strip_coedit_prefix("Fix grammar: Yesterday I see him."),
            "Yesterday I see him.",
        )
        self.assertEqual(
            md._strip_coedit_prefix("Plain sentence without prefix."),
            "Plain sentence without prefix.",
        )

    def test_is_good_raw_sentence_filters_noise_and_em_dash(self) -> None:
        self.assertTrue(md._is_good_raw_sentence("i think this patch fixes the cache bug cleanly"))
        self.assertFalse(md._is_good_raw_sentence("too short"))
        self.assertFalse(md._is_good_raw_sentence("has an em \u2014 dash right here in the middle"))
        self.assertFalse(md._is_good_raw_sentence("[deleted] by moderator a long time ago"))
        self.assertFalse(md._is_good_raw_sentence("12345 67890 11111 22222 33333 44444"))

    def test_extract_sentences_respects_max_per_doc(self) -> None:
        blob = (
            "First clean sentence about testing Mend locally. "
            "Second clean sentence that should also be extracted. "
            "Third clean sentence that exceeds max_per_doc."
        )
        out = md._extract_sentences(blob, max_per_doc=2)
        self.assertEqual(len(out), 2)
        self.assertTrue(out[0].startswith("First clean"))

    def test_cost_tracker_and_budget_guard(self) -> None:
        tracker = md.CostTracker(max_usd=1.0)
        cost = tracker.record("mistral-small-2603", 1_000_000, 1_000_000)
        self.assertAlmostEqual(cost, 0.75, places=6)
        tracker.check_budget()
        tracker.record("mistral-large-4", 1_000_000, 0)
        with self.assertRaises(RuntimeError):
            tracker.check_budget()

    def test_cache_roundtrip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "cache.jsonl"
            self.assertEqual(md._load_cache(path), {})
            md._append_cache(path, [{"key": "abc", "status": "clean"}])
            md._append_cache(path, [{"key": "def", "status": "fixed", "fixed": "hi there"}])
            loaded = md._load_cache(path)
            self.assertEqual(set(loaded.keys()), {"abc", "def"})
            self.assertEqual(loaded["def"]["fixed"], "hi there")

    def test_no_em_dashes_in_prompts(self) -> None:
        self.assertNotIn("\u2014", md.PASS_A_SYSTEM)
        self.assertNotIn("\u2014", md.PASS_B_SYSTEM)
        self.assertNotIn("\u2014", md.PASS_D_SYSTEM)
        for prompt in md.PASS_C_PROMPTS.values():
            self.assertNotIn("\u2014", prompt)
        for _cat, pat in md.TARGETED_PATTERNS:
            self.assertNotIn("\u2014", pat)


if __name__ == "__main__":
    unittest.main()
