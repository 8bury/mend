"""Tests for the Colab training scripts.

Run them with::

    python3 -m unittest discover -s scripts/train -p 'test_*.py'

The scripts themselves need torch, transformers and onnxruntime. Everything that
can be checked without them lives in `colab_common.py` and is tested here, so a
plain `python3` is enough. The script files are also compiled to catch syntax
errors, and the model wrapper gets real tests whenever torch happens to be
installed.
"""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
COLAB = HERE
sys.path.insert(0, str(COLAB))

import colab_common as cc  # noqa: E402

SCRIPTS = (
    "colab_common.py",
    "model_with_gate.py",
    "01_train_sft.py",
    "02_mine_and_dpo.py",
    "03_export_onnx.py",
)
EM_DASH = "\u2014"

try:  # pragma: no cover - depends on the machine
    import torch

    HAVE_TORCH = True
except ImportError:
    torch = None
    HAVE_TORCH = False

try:  # pragma: no cover - depends on the machine
    import transformers

    HAVE_TRANSFORMERS = True
except ImportError:
    transformers = None
    HAVE_TRANSFORMERS = False


def write_rows(path: Path, rows: list[dict]) -> Path:
    path.write_text(
        "".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows),
        encoding="utf-8",
    )
    return path


class ScriptFileTests(unittest.TestCase):
    def test_every_script_compiles(self):
        for name in SCRIPTS:
            path = COLAB / name
            self.assertTrue(path.is_file(), f"{name} is missing")
            source = path.read_text(encoding="utf-8")
            compile(source, str(path), "exec")

    def test_no_em_dashes(self):
        paths = [COLAB / name for name in SCRIPTS]
        paths.append(HERE.parent / "eval_model.py")
        paths.append(HERE.parent / "test_eval_model.py")
        paths.append(Path(__file__))
        for path in paths:
            self.assertNotIn(EM_DASH, path.read_text(encoding="utf-8"), str(path))

    def test_scripts_are_executable_as_programs(self):
        for name in ("01_train_sft.py", "02_mine_and_dpo.py", "03_export_onnx.py"):
            source = (COLAB / name).read_text(encoding="utf-8")
            self.assertIn('if __name__ == "__main__":', source)


class PairTests(unittest.TestCase):
    def test_row_with_is_clean(self):
        pair = cc.pair_from_row(
            {"input": "a", "target": "b", "source": "synthetic", "is_clean": True}
        )
        self.assertEqual(pair.source, "synthetic")
        self.assertTrue(pair.is_clean)
        self.assertEqual(pair.needs_edit, 0.0)

    def test_is_clean_is_inferred(self):
        self.assertTrue(cc.pair_from_row({"input": "Same thing", "target": "same  thing"}).is_clean)
        self.assertFalse(cc.pair_from_row({"input": "a", "target": "b"}).is_clean)
        self.assertEqual(cc.pair_from_row({"input": "a", "target": "b"}).needs_edit, 1.0)

    def test_target_defaults_to_input(self):
        pair = cc.pair_from_row({"input": "only an input"})
        self.assertEqual(pair.target, "only an input")
        self.assertTrue(pair.is_clean)

    def test_broken_rows_are_rejected(self):
        for row in ({}, {"input": ""}, {"input": 3}, {"input": "a", "target": ""}, []):
            with self.assertRaises(cc.DataError):
                cc.pair_from_row(row)

    def test_split_pairs(self):
        pairs = [
            cc.Pair("a", "a", is_clean=True),
            cc.Pair("a", "b"),
        ]
        errors, clean = cc.split_pairs(pairs)
        self.assertEqual(len(errors), 1)
        self.assertEqual(len(clean), 1)


class JsonlTests(unittest.TestCase):
    def test_round_trip(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            path = directory / "nested" / "train.jsonl"
            written = cc.write_jsonl(
                path,
                [
                    {"input": "a", "target": "b", "source": "x", "is_clean": False},
                    {"input": "c", "target": "c", "source": "y", "is_clean": True},
                ],
            )
            pairs = cc.read_jsonl(path)
        self.assertEqual(written, 2)
        self.assertEqual([pair.input for pair in pairs], ["a", "c"])
        self.assertFalse(pairs[0].is_clean)
        self.assertTrue(pairs[1].is_clean)

    def test_blank_lines_are_skipped(self):
        with tempfile.TemporaryDirectory() as workspace:
            path = Path(workspace) / "rows.jsonl"
            path.write_text('\n{"input": "a"}\n\n', encoding="utf-8")
            pairs = cc.read_jsonl(path)
        self.assertEqual(len(pairs), 1)

    def test_broken_line_reports_the_number(self):
        with tempfile.TemporaryDirectory() as workspace:
            path = Path(workspace) / "rows.jsonl"
            path.write_text('{"input": "a"}\n{"input": \n', encoding="utf-8")
            with self.assertRaises(cc.DataError) as raised:
                cc.read_jsonl(path)
        self.assertIn(":2:", str(raised.exception))

    def test_missing_file_is_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            with self.assertRaises(cc.DataError):
                cc.read_jsonl(Path(workspace) / "absent.jsonl")


class MiningTests(unittest.TestCase):
    def test_clean_sentence_that_was_rewritten_is_a_false_positive(self):
        pair = cc.Pair("i love radiohead", "i love radiohead", is_clean=True)
        self.assertEqual(
            cc.classify_output(pair, "i love radioed"), ("fp", "i love radiohead")
        )

    def test_clean_sentence_left_alone_is_not_mined(self):
        pair = cc.Pair("i love radiohead", "i love radiohead", is_clean=True)
        self.assertIsNone(cc.classify_output(pair, "I love radiohead"))
        self.assertIsNone(cc.build_dpo_pair(pair, "i love radiohead"))

    def test_missed_error_is_mined(self):
        pair = cc.Pair("the people is happy", "the people are happy")
        self.assertEqual(
            cc.classify_output(pair, "the people is happy"),
            ("miss", "the people are happy"),
        )

    def test_wrong_fix_is_mined(self):
        pair = cc.Pair("the people is happy", "the people are happy")
        self.assertEqual(
            cc.classify_output(pair, "the people was happy"),
            ("miss", "the people are happy"),
        )

    def test_correct_fix_is_not_mined(self):
        pair = cc.Pair("the people is happy", "the people are happy")
        self.assertIsNone(cc.classify_output(pair, "The people are happy"))

    def test_a_different_punctuation_mark_still_counts_as_a_miss(self):
        pair = cc.Pair("the people is happy", "the people are happy")
        self.assertEqual(
            cc.classify_output(pair, "the people are happy."),
            ("miss", "the people are happy"),
        )

    def test_empty_output_is_ignored(self):
        pair = cc.Pair("a b c", "a b d")
        self.assertIsNone(cc.classify_output(pair, "   "))

    def test_pair_rows_carry_the_chosen_side(self):
        pair = cc.Pair("the people is happy", "the people are happy", source="homophone")
        row = cc.build_dpo_pair(pair, "the people was happy")
        self.assertEqual(
            row,
            {
                "input": "the people is happy",
                "chosen": "the people are happy",
                "rejected": "the people was happy",
                "kind": "miss",
                "source": "homophone",
            },
        )

    def test_stats_count_each_kind(self):
        stats = cc.mining_stats(
            [{"kind": "fp"}, {"kind": "fp"}, {"kind": "miss"}],
            clean_scanned=10,
            error_scanned=5,
        )
        self.assertEqual(stats["mined"], 3)
        self.assertEqual(stats["false_positives"], 2)
        self.assertEqual(stats["misses"], 1)
        self.assertAlmostEqual(stats["false_positive_rate"], 20.0)
        self.assertAlmostEqual(stats["miss_rate"], 20.0)

    def test_stats_without_scanned_rows(self):
        stats = cc.mining_stats([], clean_scanned=0, error_scanned=0)
        self.assertIsNone(stats["false_positive_rate"])
        self.assertIsNone(stats["miss_rate"])


class GateMetricTests(unittest.TestCase):
    def test_sigmoid_and_softplus(self):
        self.assertAlmostEqual(cc.sigmoid(0.0), 0.5)
        self.assertEqual(cc.sigmoid(-1000.0), 0.0)
        self.assertAlmostEqual(cc.softplus(0.0), 0.6931471805599453)
        self.assertAlmostEqual(cc.softplus(-0.5), 0.47407698418010663)

    def test_roc_auc_separates_the_classes(self):
        self.assertAlmostEqual(
            cc.roc_auc([0.1, 0.4, 0.35, 0.8], [0.0, 0.0, 1.0, 1.0]), 0.75
        )

    def test_roc_auc_with_ties_and_degenerate_samples(self):
        self.assertAlmostEqual(cc.roc_auc([0.5, 0.5], [0.0, 1.0]), 0.5)
        self.assertIsNone(cc.roc_auc([0.1, 0.9], [1.0, 1.0]))
        self.assertIsNone(cc.roc_auc([], []))

    def test_threshold_row_counts_accuracy_recall_and_false_positives(self):
        row = cc.threshold_row([0.4, 0.2], [1.0, 0.0], 0.3)
        self.assertAlmostEqual(row["accuracy"], 1.0)
        self.assertAlmostEqual(row["recall"], 100.0)
        self.assertAlmostEqual(row["false_positive_rate"], 0.0)

    def test_threshold_row_when_the_gate_fires_on_clean_text(self):
        row = cc.threshold_row([0.9, 0.9], [0.0, 1.0], 0.35)
        self.assertAlmostEqual(row["recall"], 100.0)
        self.assertAlmostEqual(row["false_positive_rate"], 100.0)
        self.assertAlmostEqual(row["accuracy"], 0.5)

    def test_gate_report_lists_every_threshold(self):
        report = cc.gate_report(
            [0.5, 0.1, 0.8, 0.45], [1.0, 0.0, 1.0, 0.0], thresholds=(0.2, 0.5)
        )
        self.assertAlmostEqual(report["roc_auc"], 1.0)
        self.assertEqual([row["threshold"] for row in report["rows"]], [0.2, 0.5])

    def test_calibration_keeps_error_recall(self):
        threshold = cc.calibrate_gate_threshold([0.9, 0.8, 0.1], [1.0, 1.0, 0.0])
        self.assertAlmostEqual(threshold, 0.8)

    def test_calibration_spends_recall_first(self):
        threshold = cc.calibrate_gate_threshold([0.9, 0.2, 0.1], [1.0, 1.0, 0.0])
        self.assertAlmostEqual(threshold, 0.2)

    def test_calibration_falls_back_without_errors(self):
        self.assertAlmostEqual(
            cc.calibrate_gate_threshold([0.05, 0.1], [0.0, 0.0]), cc.DEFAULT_GATE_THRESHOLD
        )

    def test_calibration_never_skips_when_the_gate_says_nothing(self):
        self.assertAlmostEqual(
            cc.calibrate_gate_threshold([0.0, 0.0], [0.0, 1.0]), 0.0
        )


class DpoMathTests(unittest.TestCase):
    def test_identical_models_give_the_reference_loss(self):
        loss = cc.dpo_loss_value(1.0, 1.0, 1.0, 1.0, beta=0.1)
        self.assertAlmostEqual(loss, 0.6931471805599453)

    def test_preferring_the_chosen_side_lowers_the_loss(self):
        relaxed = cc.dpo_loss_value(-2.0, -8.0, -2.0, -8.0)
        aligned = cc.dpo_loss_value(-2.0, -8.0, -8.0, -2.0)
        self.assertLess(aligned, relaxed)

    def test_beta_scales_the_margin(self):
        small = cc.dpo_loss_value(-1.0, -5.0, -3.0, -3.0, beta=0.1)
        large = cc.dpo_loss_value(-1.0, -5.0, -3.0, -3.0, beta=1.0)
        self.assertLess(large, small)


class ExportHelperTests(unittest.TestCase):
    def test_mend_config_round_trip(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            path = cc.write_mend_config(directory, "gec: ", 0.3456, use_kv_cache=False)
            document = cc.read_mend_config(directory)
        self.assertEqual(path.name, cc.MEND_CONFIG)
        self.assertEqual(document["prefix"], "gec: ")
        self.assertAlmostEqual(document["gate_threshold"], 0.3456)
        self.assertFalse(document["use_kv_cache"])

    def test_missing_config_reads_as_empty(self):
        with tempfile.TemporaryDirectory() as workspace:
            self.assertEqual(cc.read_mend_config(Path(workspace)), {})

    def test_broken_config_is_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            (directory / cc.MEND_CONFIG).write_text("{oops", encoding="utf-8")
            with self.assertRaises(cc.DataError):
                cc.read_mend_config(directory)

    def test_manifest_records_real_sizes(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            (directory / "a.onnx").write_bytes(b"12345")
            (directory / cc.TOKENIZER_FILE).write_text("{}", encoding="utf-8")
            entries = cc.write_manifest(directory, ["a.onnx", cc.TOKENIZER_FILE])
            text = (directory / cc.MANIFEST).read_text(encoding="utf-8")
        self.assertEqual(entries, [("a.onnx", 5), (cc.TOKENIZER_FILE, 2)])
        self.assertEqual(text, "a.onnx 5\ntokenizer.json 2\n")

    def test_manifest_refuses_a_missing_file(self):
        with tempfile.TemporaryDirectory() as workspace:
            with self.assertRaises(cc.DataError):
                cc.write_manifest(Path(workspace), ["absent.onnx"])

    def test_manifest_text_shape(self):
        self.assertEqual(cc.manifest_text([("a", 1), ("b", 22)]), "a 1\nb 22\n")

    def test_describe_bytes(self):
        self.assertTrue(cc.describe_bytes(3 * 1024 ** 2).endswith("MB"))
        self.assertTrue(cc.describe_bytes(1536).endswith("KB"))


@unittest.skipUnless(
    HAVE_TORCH and HAVE_TRANSFORMERS, "needs torch and transformers installed"
)
class ModelWrapperTests(unittest.TestCase):  # pragma: no cover - needs the stack
    def tiny_model(self):
        from transformers import T5Config, T5ForConditionalGeneration

        from model_with_gate import T5WithEditGate

        config = T5Config(
            vocab_size=64,
            d_model=32,
            d_kv=8,
            d_ff=64,
            num_layers=2,
            num_heads=4,
            decoder_start_token_id=0,
            pad_token_id=0,
            eos_token_id=1,
        )
        base = T5ForConditionalGeneration(config)
        return T5WithEditGate(base)

    def batch(self):
        input_ids = torch.tensor([[5, 6, 7, 1], [8, 9, 0, 0]], dtype=torch.long)
        attention_mask = torch.tensor([[1, 1, 1, 1], [1, 1, 0, 0]], dtype=torch.long)
        labels = torch.tensor([[10, 11, 1], [12, 1, -100]], dtype=torch.long)
        needs_edit = torch.tensor([1.0, 0.0])
        return input_ids, attention_mask, labels, needs_edit

    def test_forward_returns_both_losses(self):
        model = self.tiny_model()
        input_ids, attention_mask, labels, needs_edit = self.batch()
        result = model(
            input_ids=input_ids,
            attention_mask=attention_mask,
            labels=labels,
            needs_edit=needs_edit,
        )
        self.assertEqual(tuple(result["needs_edit_logit"].shape), (2,))
        self.assertTrue(torch.isfinite(result["lm_loss"]))
        self.assertTrue(torch.isfinite(result["gate_loss"]))
        expected = result["lm_loss"] + 0.3 * result["gate_loss"]
        self.assertAlmostEqual(float(result["loss"]), float(expected), places=4)

    def test_forward_without_a_gate_label_returns_the_lm_loss(self):
        model = self.tiny_model()
        input_ids, attention_mask, labels, _ = self.batch()
        result = model(input_ids=input_ids, attention_mask=attention_mask, labels=labels)
        self.assertIsNone(result["gate_loss"])
        self.assertAlmostEqual(float(result["loss"]), float(result["lm_loss"]), places=4)

    def test_masked_mean_pool_ignores_padding(self):
        from model_with_gate import masked_mean_pool

        hidden = torch.tensor([[[1.0, 1.0], [3.0, 3.0], [9.0, 9.0]]])
        mask = torch.tensor([[1, 1, 0]])
        pooled = masked_mean_pool(hidden, mask)
        self.assertAlmostEqual(float(pooled[0, 0]), 2.0)

    def test_save_and_load_round_trip(self):
        model = self.tiny_model()
        with tempfile.TemporaryDirectory() as workspace:
            directory = model.save_pretrained(Path(workspace) / "checkpoint")
            self.assertTrue((directory / "edit_gate.pt").is_file())
            loaded = type(model).from_pretrained(directory)
            for left, right in zip(
                model.edit_gate.state_dict().values(),
                loaded.edit_gate.state_dict().values(),
            ):
                self.assertTrue(torch.equal(left, right))


if __name__ == "__main__":
    unittest.main()
