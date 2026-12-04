"""Dependency free helpers shared by the Colab training scripts.

The Colab scripts need torch, transformers and onnxruntime. The parts that do
not need any of them live here: reading and writing the JSONL datasets, the
metrics that judge the edit gate, the decision of whether a mined sentence
becomes a DPO pair, and the files Mend reads from a model directory.

Keeping those here is what lets ``test_colab_scripts.py`` run with
``python3 -m unittest`` on a machine with no deep learning packages installed.

``scripts/train/eval_model.py`` stays standalone on purpose: it carries its own
small reader for ``mend_config.json`` so that one file can be copied around and
used on its own.
"""

from __future__ import annotations

import json
import math
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable, Sequence

DEFAULT_PREFIX = "Fix grammatical errors in this sentence: "
DEFAULT_GATE_THRESHOLD = 0.35
GATE_THRESHOLDS = (0.2, 0.3, 0.35, 0.5)
DEFAULT_MIN_RECALL = 0.97

MEND_CONFIG = "mend_config.json"
MANIFEST = "manifest.txt"
TOKENIZER_FILE = "tokenizer.json"
ENCODER_FILE = "encoder_model.onnx"
DECODER_FILE = "decoder_model.onnx"
DECODER_PAST_FILE = "decoder_with_past_model.onnx"

MEND_FILES = (ENCODER_FILE, DECODER_FILE, TOKENIZER_FILE)


class DataError(ValueError):
    """A dataset line or a generated file that cannot be used."""


# --------------------------------------------------------------------------
# Text
# --------------------------------------------------------------------------


def normalize(text: str) -> str:
    """Case and whitespace insensitive form, used to compare sentences.

    Two sentences that normalize to the same string are treated as identical,
    so a model that only fixes spacing is not counted as having edited.
    """

    return " ".join(str(text).split()).casefold()


# --------------------------------------------------------------------------
# Datasets
# --------------------------------------------------------------------------


@dataclass(frozen=True)
class Pair:
    """One training row: a sentence and the correction it should produce."""

    input: str
    target: str
    source: str = ""
    is_clean: bool = False

    @property
    def needs_edit(self) -> float:
        """Gate label: 0.0 for a sentence that is already correct, 1.0 otherwise."""

        return 0.0 if self.is_clean else 1.0


def pair_from_row(row: dict, where: str = "") -> Pair:
    """Build a `Pair` from one JSONL row.

    A row written by the dataset builders has ``input``, ``target``, ``source``
    and ``is_clean``. Older and hand written files often skip ``is_clean``, so
    it is inferred from ``input == target``.
    """

    if not isinstance(row, dict):
        raise DataError(f"{where}: every line must be a JSON object")
    text = row.get("input")
    if not isinstance(text, str) or not text.strip():
        raise DataError(f"{where}: a line is missing a string `input`")
    target = row.get("target")
    if target is None:
        target = text
    if not isinstance(target, str) or not target.strip():
        raise DataError(f"{where}: `target` must be a non empty string")
    source = row.get("source", "")
    if not isinstance(source, str):
        source = str(source)
    clean = row.get("is_clean")
    if isinstance(clean, bool):
        is_clean = clean
    else:
        is_clean = normalize(text) == normalize(target)
    return Pair(input=text, target=target, source=source, is_clean=is_clean)


def read_jsonl(path: Path | str) -> list[Pair]:
    """Read a dataset file, one JSON object per line, blank lines skipped."""

    location = Path(path)
    try:
        raw = location.read_text(encoding="utf-8")
    except OSError as error:
        raise DataError(f"{location}: {error}") from error
    pairs: list[Pair] = []
    for number, line in enumerate(raw.splitlines(), start=1):
        if not line.strip():
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError as error:
            raise DataError(f"{location}:{number}: {error}") from error
        pairs.append(pair_from_row(row, f"{location}:{number}"))
    return pairs


def write_jsonl(path: Path | str, rows: Iterable[dict]) -> int:
    """Write one JSON object per line, creating parent directories."""

    location = Path(path)
    location.parent.mkdir(parents=True, exist_ok=True)
    written = 0
    with location.open("w", encoding="utf-8") as handle:
        for row in rows:
            handle.write(json.dumps(row, ensure_ascii=False) + "\n")
            written += 1
    return written


def split_pairs(pairs: Sequence[Pair]) -> tuple[list[Pair], list[Pair]]:
    """Split into (error pairs, clean pairs), which is how mining looks at them."""

    errors = [pair for pair in pairs if not pair.is_clean]
    clean = [pair for pair in pairs if pair.is_clean]
    return errors, clean


# --------------------------------------------------------------------------
# Hard negative mining
# --------------------------------------------------------------------------


def classify_output(pair: Pair, output: str) -> tuple[str, str] | None:
    """Decide whether one model output is worth a DPO pair.

    Returns ``(kind, chosen)`` or ``None`` when the output is already what we
    want, so mining produces pairs only where the model actually misbehaves:

    ``fp``
        A clean sentence that the model changed. The chosen side is the
        original sentence and the rejected side is the model output.

    ``miss``
        An error sentence that the model left alone or corrected wrongly. The
        chosen side is the target and the rejected side is the model output.
    """

    produced = normalize(output)
    original = normalize(pair.input)
    if not produced:
        return None
    if pair.is_clean:
        if produced == original:
            return None
        return "fp", pair.input
    if produced == normalize(pair.target):
        return None
    return "miss", pair.target


def build_dpo_pair(pair: Pair, output: str) -> dict | None:
    """Turn one model output into a JSONL ready DPO row, or ``None``."""

    decision = classify_output(pair, output)
    if decision is None:
        return None
    kind, chosen = decision
    if normalize(chosen) == normalize(output):
        return None
    return {
        "input": pair.input,
        "chosen": chosen,
        "rejected": output,
        "kind": kind,
        "source": pair.source,
    }


def mining_stats(
    pairs: Sequence[dict],
    clean_scanned: int = 0,
    error_scanned: int = 0,
) -> dict:
    """Counts for the mining report."""

    false_positives = sum(1 for pair in pairs if pair.get("kind") == "fp")
    misses = sum(1 for pair in pairs if pair.get("kind") == "miss")
    return {
        "mined": len(pairs),
        "false_positives": false_positives,
        "misses": misses,
        "clean_scanned": clean_scanned,
        "error_scanned": error_scanned,
        "false_positive_rate": _ratio(false_positives, clean_scanned),
        "miss_rate": _ratio(misses, error_scanned),
    }


def _ratio(part: int, whole: int) -> float | None:
    return None if whole <= 0 else 100.0 * part / whole


# --------------------------------------------------------------------------
# Gate metrics
# --------------------------------------------------------------------------


def sigmoid(value: float) -> float:
    """Logistic function that does not overflow on large negative inputs."""

    number = float(value)
    if number >= 0.0:
        return 1.0 / (1.0 + math.exp(-number))
    scaled = math.exp(number)
    return scaled / (1.0 + scaled)


def softplus(value: float) -> float:
    """log(1 + exp(value)), computed without overflowing."""

    number = float(value)
    if number > 0.0:
        return number + math.log1p(math.exp(-number))
    return math.log1p(math.exp(number))


def roc_auc(scores: Sequence[float], labels: Sequence[float]) -> float | None:
    """Area under the ROC curve, ties counted as half, ``None`` if undefined."""

    pairs = [
        (float(score), 1 if label >= 0.5 else 0)
        for score, label in zip(scores, labels)
    ]
    positives = sum(1 for _, label in pairs if label == 1)
    negatives = len(pairs) - positives
    if positives == 0 or negatives == 0:
        return None
    order = sorted(range(len(pairs)), key=lambda index: pairs[index][0])
    ranks = [0.0] * len(pairs)
    position = 0
    while position < len(order):
        end = position
        while end + 1 < len(order) and pairs[order[end + 1]][0] == pairs[order[position]][0]:
            end += 1
        shared = (position + end) / 2.0 + 1.0
        for index in range(position, end + 1):
            ranks[order[index]] = shared
        position = end + 1
    rank_sum = sum(
        rank for rank, (_, label) in zip(ranks, pairs) if label == 1
    )
    return (rank_sum - positives * (positives + 1) / 2.0) / (positives * negatives)


def threshold_row(
    scores: Sequence[float], labels: Sequence[float], threshold: float
) -> dict:
    """Accuracy, error recall and clean false positive rate at one threshold.

    The gate runs the language model when its score reaches the threshold, so a
    clean sentence scoring above it is a false positive and an error sentence
    scoring below it is a skip that loses the fix.
    """

    total = 0
    correct = 0
    errors = 0
    errors_kept = 0
    clean = 0
    clean_triggered = 0
    for score, label in zip(scores, labels):
        positive = label >= 0.5
        fired = float(score) >= threshold
        total += 1
        correct += 1 if fired == positive else 0
        if positive:
            errors += 1
            errors_kept += 1 if fired else 0
        else:
            clean += 1
            clean_triggered += 1 if fired else 0
    return {
        "threshold": threshold,
        "accuracy": None if total == 0 else correct / total,
        "recall": _ratio(errors_kept, errors),
        "false_positive_rate": _ratio(clean_triggered, clean),
    }


def gate_report(
    scores: Sequence[float],
    labels: Sequence[float],
    thresholds: Sequence[float] = GATE_THRESHOLDS,
) -> dict:
    """ROC-AUC plus one row per threshold, for the training log."""

    return {
        "roc_auc": roc_auc(scores, labels),
        "rows": [threshold_row(scores, labels, value) for value in thresholds],
    }


def calibrate_gate_threshold(
    scores: Sequence[float],
    labels: Sequence[float],
    min_recall: float = DEFAULT_MIN_RECALL,
    default: float = DEFAULT_GATE_THRESHOLD,
) -> float:
    """Highest threshold that still keeps `min_recall` of the errors.

    Skipping an error means the sentence keeps its mistake, which is the one
    failure a grammar checker cannot afford, so the calibration spends recall
    first and takes whatever false positive reduction is left over. Scans down
    from 1.0 in steps of 0.01 and returns `default` when the sample holds no
    errors to calibrate against.
    """

    errors = [
        float(score)
        for score, label in zip(scores, labels)
        if label >= 0.5
    ]
    if not errors:
        return default
    wanted = max(0.0, min(1.0, float(min_recall)))
    for step in range(100, -1, -1):
        threshold = round(step / 100.0, 2)
        kept = sum(1 for score in errors if score >= threshold)
        if kept / len(errors) >= wanted:
            return threshold
    return 0.0


# --------------------------------------------------------------------------
# DPO
# --------------------------------------------------------------------------


def dpo_loss_value(
    policy_chosen: float,
    policy_rejected: float,
    reference_chosen: float,
    reference_rejected: float,
    beta: float = 0.1,
) -> float:
    """The DPO loss for one pair, as ``-log sigmoid(beta * margin)``.

    The torch loop applies exactly this formula to tensors; this version exists
    so the arithmetic can be checked without a GPU.
    """

    margin = (policy_chosen - policy_rejected) - (
        reference_chosen - reference_rejected
    )
    return softplus(-beta * margin)


# --------------------------------------------------------------------------
# Export directory
# --------------------------------------------------------------------------


def write_mend_config(
    directory: Path | str,
    prefix: str,
    gate_threshold: float,
    use_kv_cache: bool = True,
) -> Path:
    """Write the three settings `eval_model.py` reads back."""

    location = Path(directory) / MEND_CONFIG
    location.parent.mkdir(parents=True, exist_ok=True)
    document = {
        "prefix": prefix,
        "gate_threshold": round(float(gate_threshold), 4),
        "use_kv_cache": bool(use_kv_cache),
    }
    location.write_text(
        json.dumps(document, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    return location


def read_mend_config(directory: Path | str) -> dict:
    """Read `mend_config.json` from a model directory, empty when absent."""

    location = Path(directory) / MEND_CONFIG
    if not location.is_file():
        return {}
    try:
        document = json.loads(location.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise DataError(f"{location}: {error}") from error
    if not isinstance(document, dict):
        raise DataError(f"{location}: expected a JSON object")
    return document


def manifest_text(entries: Sequence[tuple[str, int]]) -> str:
    """``<filename> <bytes>`` per line, the layout Mend parses."""

    return "".join(f"{name} {size}\n" for name, size in entries)


def write_manifest(
    directory: Path | str, names: Sequence[str] = MEND_FILES
) -> list[tuple[str, int]]:
    """Write `manifest.txt` for the named files and return what was recorded."""

    location = Path(directory)
    entries: list[tuple[str, int]] = []
    for name in names:
        path = location / name
        if not path.is_file():
            raise DataError(f"{path}: missing, cannot record its size")
        entries.append((name, path.stat().st_size))
    (location / MANIFEST).write_text(manifest_text(entries), encoding="utf-8")
    return entries


def describe_bytes(size: int) -> str:
    """Human readable size, for the export log."""

    megabytes = size / 1024 ** 2
    if megabytes >= 1:
        return f"{megabytes:6.2f} MB"
    return f"{size / 1024:6.1f} KB"
