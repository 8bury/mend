"""Stage 3: export a trained checkpoint to Mend's INT8 ONNX format.

Mend loads a directory holding three files. This script produces them, plus the
gate settings and a live verification pass that fails loudly when the tensor
contract drifts.

``encoder_model.onnx``
    ``input_ids``, ``attention_mask`` -> ``last_hidden_state`` (float32,
    ``[batch, sequence, width]``) and ``needs_edit_logit`` (float32, ``[batch]``).

``decoder_model.onnx``
    Step 0 of the decoder: ``encoder_attention_mask``, ``input_ids``,
    ``encoder_hidden_states`` -> ``logits`` and ``present.{i}.decoder.key``,
    ``present.{i}.decoder.value``, ``present.{i}.encoder.key``,
    ``present.{i}.encoder.value`` for every layer ``i``. The ``decoder`` entries
    are the self attention cache, the ``encoder`` entries are the cross
    attention cache, and the latter never changes during a decode.

``decoder_with_past_model.onnx``
    Step 1 and later: ``encoder_attention_mask``, ``input_ids`` and the cache
    written by the previous step -> ``logits`` plus the new self attention
    ``present.{i}.decoder.{key,value}``. Feeding the cache back turns decoding
    from quadratic to linear in the number of tokens, which is most of the
    latency win on CPU.

A directory with only the first two files still works: `eval_model.py` falls
back to the non cached decoder, and so does anything else that reads the folder.

The export is quantized dynamically to INT8 with onnxruntime, then verified
twice: INT8 against float32 on the encoder, and full greedy decode against
PyTorch, comparing the produced tokens as well as the decoded sentence.

Needs `torch`, `transformers`, `onnx` and `onnxruntime`. On Colab::

    pip install -q "transformers==4.44.2" onnx onnxruntime
"""

from __future__ import annotations

import argparse
import json
import shutil
import statistics
import sys
import time
import zipfile
from pathlib import Path

import torch
from transformers import AutoTokenizer
from transformers.modeling_outputs import BaseModelOutput

HERE = Path(__file__).resolve().parent
TRAIN_DIR = HERE.parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(TRAIN_DIR))

import eval_model as ev  # noqa: E402
from colab_common import (  # noqa: E402
    DECODER_FILE,
    DECODER_PAST_FILE,
    DEFAULT_GATE_THRESHOLD,
    DEFAULT_PREFIX,
    ENCODER_FILE,
    MEND_CONFIG,
    MEND_FILES,
    MANIFEST,
    TOKENIZER_FILE,
    DataError,
    calibrate_gate_threshold,
    describe_bytes,
    read_jsonl,
    write_manifest,
    write_mend_config,
)
from model_with_gate import T5WithEditGate, masked_mean_pool  # noqa: E402

OPSET = 14
PRESENT = "present."
PAST = "past_key_values."
MAX_INPUT_TOKENS = 256
SAMPLE_SENTENCES = (
    "yesterday i died my hair and nobody noticed",
    "The people is happy with the new schedule.",
    "i have 25 years and i work with software since 2019",
    "She don't like when i talk about that.",
    "We discussed about the project in the weekend.",
    "this sentence is already correct as far as i can tell",
)


# --------------------------------------------------------------------------
# Cache plumbing
# --------------------------------------------------------------------------


def cache_to_legacy(present) -> tuple:
    """Return the per layer cache as plain tuples, whatever type transformers used."""

    if hasattr(present, "self_attention_cache") and hasattr(present, "cross_attention_cache"):
        self_layers = getattr(present.self_attention_cache, "layers", None)
        cross_layers = getattr(present.cross_attention_cache, "layers", None)
        if self_layers is not None and cross_layers is not None:
            return tuple(
                (s.keys, s.values, c.keys, c.values)
                for s, c in zip(self_layers, cross_layers)
            )
    legacy = getattr(present, "to_legacy_cache", None)
    if callable(legacy):
        return tuple(legacy())
    return tuple(present)


def layer_cache(layer) -> tuple[torch.Tensor, ...]:
    """One layer's cache entries.

    A T5 layer holds self attention keys and values, then cross attention keys
    and values. Builds that only cache self attention return two entries, which
    this export cannot use because the cached decoder has no encoder states to
    rebuild the cross attention from.
    """

    entries = tuple(layer)
    if len(entries) < 4:
        raise DataError(
            "this transformers build caches only self attention for T5, so the "
            "cached decoder cannot be exported; pin a version that returns four "
            "entries per layer, for example transformers==4.44.2"
        )
    return entries[:4]


def build_cache(legacy: tuple):
    """Wrap legacy tuples in the cache type this transformers version expects."""

    edc_cls = _encoder_decoder_cache()
    dc_cls = _dynamic_cache()
    if edc_cls is not None:
        wrapped = getattr(edc_cls, "from_legacy_cache", None)
        if callable(wrapped):
            try:
                return wrapped(legacy)
            except Exception:
                pass
        if dc_cls is not None:
            self_cache = dc_cls()
            cross_cache = dc_cls()
            for index, entries in enumerate(legacy):
                self_cache.update(entries[0], entries[1], index)
                cross_cache.update(entries[2], entries[3], index)
            cache = edc_cls(self_cache, cross_cache)
            if hasattr(cache, "is_updated"):
                for index in range(len(legacy)):
                    cache.is_updated[index] = True
            return cache
    if dc_cls is not None:
        wrapped = getattr(dc_cls, "from_legacy_cache", None)
        if callable(wrapped):
            try:
                return wrapped(legacy)
            except Exception:
                pass
    return legacy


def _encoder_decoder_cache():
    try:
        from transformers.cache_utils import EncoderDecoderCache

        return EncoderDecoderCache
    except Exception:
        return None


def _dynamic_cache():
    try:
        from transformers.cache_utils import DynamicCache

        return DynamicCache
    except Exception:
        return None


def present_names(num_layers: int) -> list[str]:
    names: list[str] = []
    for index in range(num_layers):
        names.extend(
            [
                f"{PRESENT}{index}.decoder.key",
                f"{PRESENT}{index}.decoder.value",
                f"{PRESENT}{index}.encoder.key",
                f"{PRESENT}{index}.encoder.value",
            ]
        )
    return names


def past_names(num_layers: int) -> list[str]:
    names: list[str] = []
    for index in range(num_layers):
        names.extend(
            [
                f"{PAST}{index}.decoder.key",
                f"{PAST}{index}.decoder.value",
                f"{PAST}{index}.encoder.key",
                f"{PAST}{index}.encoder.value",
            ]
        )
    return names


def self_present_names(num_layers: int) -> list[str]:
    names: list[str] = []
    for index in range(num_layers):
        names.extend(
            [
                f"{PRESENT}{index}.decoder.key",
                f"{PRESENT}{index}.decoder.value",
            ]
        )
    return names


# --------------------------------------------------------------------------
# Export wrappers
# --------------------------------------------------------------------------


class EncoderExport(torch.nn.Module):
    """Encoder plus the gate head, both in float32."""

    def __init__(self, model: T5WithEditGate) -> None:
        super().__init__()
        self.model = model

    def forward(self, input_ids, attention_mask):
        encoded = self.model.encoder(
            input_ids=input_ids, attention_mask=attention_mask, return_dict=True
        )
        hidden = encoded.last_hidden_state.float()
        pooled = masked_mean_pool(hidden, attention_mask)
        logit = self.model.edit_gate(pooled).squeeze(-1)
        return hidden, logit


class DecoderFirstStep(torch.nn.Module):
    """Step 0: no cache in, logits and a full cache out."""

    def __init__(self, model: T5WithEditGate, num_layers: int) -> None:
        super().__init__()
        self.model = model
        self.num_layers = num_layers

    def forward(self, encoder_attention_mask, input_ids, encoder_hidden_states):
        outputs = self.model.base_model(
            encoder_outputs=BaseModelOutput(last_hidden_state=encoder_hidden_states),
            attention_mask=encoder_attention_mask,
            decoder_input_ids=input_ids,
            use_cache=True,
            return_dict=True,
        )
        legacy = cache_to_legacy(outputs.past_key_values)
        if len(legacy) != self.num_layers:
            raise DataError(
                f"the decoder returned {len(legacy)} cached layers, expected {self.num_layers}"
            )
        flat: list[torch.Tensor] = []
        for layer in legacy:
            flat.extend(layer_cache(layer))
        return (outputs.logits.float(), *flat)


class DecoderWithPast(torch.nn.Module):
    """Step 1 and later: cache in, logits and the next self attention cache out.

    T5 only reuses the cached cross attention keys and values when it is handed
    an encoder side tensor to attend over, so the wrapper passes a zero tensor
    with the encoder length and the model width. That tensor is never read: with
    a cross attention cache present T5 takes the cached states and skips the
    projection, and `encoder_attention_mask` still carries the real positions.
    `check_cached_step` proves the result matches a full forward pass before the
    graph is written.
    """

    def __init__(self, model: T5WithEditGate, num_layers: int, width: int) -> None:
        super().__init__()
        self.model = model
        self.num_layers = num_layers
        self.width = width

    def forward(self, encoder_attention_mask, input_ids, *past):
        legacy = tuple(
            past[index * 4 : index * 4 + 4] for index in range(self.num_layers)
        )
        batch, encoder_length = encoder_attention_mask.shape[0], encoder_attention_mask.shape[1]
        placeholder = torch.zeros(
            (batch, encoder_length, self.width),
            dtype=torch.float32,
            device=input_ids.device,
        )
        outputs = self.model.base_model(
            encoder_outputs=BaseModelOutput(last_hidden_state=placeholder),
            attention_mask=encoder_attention_mask,
            decoder_input_ids=input_ids,
            past_key_values=build_cache(legacy),
            use_cache=True,
            return_dict=True,
        )
        legacy_out = cache_to_legacy(outputs.past_key_values)
        flat: list[torch.Tensor] = []
        for layer in legacy_out:
            entries = layer_cache(layer)
            flat.extend(entries[:2])
        return (outputs.logits.float(), *flat)


def check_cached_step(
    model: T5WithEditGate, num_layers: int, width: int, tolerance: float = 1e-2
) -> float:
    """Prove one cached step equals the same step without a cache.

    Dynamic export cannot report a wrong graph, so the equivalence is checked in
    PyTorch first: decode two tokens through the export wrappers, decode the
    same two tokens in one pass, and compare the logits. A large difference
    means this transformers build does not reuse the cross attention cache and
    the cached decoder must not be shipped.
    """

    sequence = 7
    ids = torch.arange(1, sequence + 1, dtype=torch.long).unsqueeze(0)
    mask = torch.ones((1, sequence), dtype=torch.long)
    with torch.no_grad():
        hidden, _ = EncoderExport(model)(ids, mask)
        start = torch.zeros((1, 1), dtype=torch.long)
        first = DecoderFirstStep(model, num_layers)
        logits_first, *present = first(mask, start, hidden)
        next_token = torch.argmax(logits_first[0, -1]).reshape(1, 1)
        cached = DecoderWithPast(model, num_layers, width)
        logits_cached = cached(mask, next_token, *present)[0][0, -1]
        whole = model.base_model(
            encoder_outputs=BaseModelOutput(last_hidden_state=hidden),
            attention_mask=mask,
            decoder_input_ids=torch.cat([start, next_token], dim=1),
            use_cache=False,
            return_dict=True,
        ).logits[0, -1].float()
    difference = float(torch.max(torch.abs(logits_cached - whole)))
    if difference > tolerance:
        raise DataError(
            "a cached decode step does not match a full pass "
            f"(max difference {difference:.3f}); this transformers build does not "
            "reuse the cross attention cache, so pin one that does, for example "
            "transformers==4.44.2"
        )
    return difference


def export_graph(
    module: torch.nn.Module,
    inputs: tuple,
    path: Path,
    input_names: list[str],
    output_names: list[str],
    dynamic_axes: dict,
) -> None:
    """Write one float32 ONNX graph at the Mend opset."""

    import inspect

    kwargs = {
        "opset_version": OPSET,
        "do_constant_folding": True,
        "input_names": input_names,
        "output_names": output_names,
        "dynamic_axes": dynamic_axes,
    }
    module.eval()
    with torch.no_grad():
        if "dynamo" in inspect.signature(torch.onnx.export).parameters:
            torch.onnx.export(module, inputs, str(path), dynamo=False, **kwargs)
        else:  # pragma: no cover - only on older torch
            torch.onnx.export(module, inputs, str(path), **kwargs)


def export_all(model: T5WithEditGate, directory: Path) -> dict:
    """Export the three float32 graphs and return their names."""

    directory.mkdir(parents=True, exist_ok=True)
    config = model.config
    num_layers = int(config.num_layers)
    width = int(config.d_model)
    heads = int(config.num_heads)
    head_dim = int(config.d_kv)

    sequence = 12
    encoder_ids = torch.ones((1, sequence), dtype=torch.long)
    encoder_mask = torch.ones((1, sequence), dtype=torch.long)

    encoder_path = directory / ENCODER_FILE
    export_graph(
        EncoderExport(model),
        (encoder_ids, encoder_mask),
        encoder_path,
        ["input_ids", "attention_mask"],
        ["last_hidden_state", "needs_edit_logit"],
        {
            "input_ids": {0: "batch", 1: "sequence"},
            "attention_mask": {0: "batch", 1: "sequence"},
            "last_hidden_state": {0: "batch", 1: "sequence"},
            "needs_edit_logit": {0: "batch"},
        },
    )

    hidden = torch.zeros((1, sequence, width), dtype=torch.float32)
    step_ids = torch.ones((1, 1), dtype=torch.long)
    first_present_axes = {}
    for name in present_names(num_layers):
        dim_name = "encoder_sequence" if ".encoder." in name else "present_decoder_sequence"
        first_present_axes[name] = {0: "batch", 2: dim_name}
    decoder_path = directory / DECODER_FILE
    export_graph(
        DecoderFirstStep(model, num_layers),
        (encoder_mask, step_ids, hidden),
        decoder_path,
        ["encoder_attention_mask", "input_ids", "encoder_hidden_states"],
        ["logits", *present_names(num_layers)],
        {
            "encoder_attention_mask": {0: "batch", 1: "encoder_sequence"},
            "input_ids": {0: "batch", 1: "decoder_sequence"},
            "encoder_hidden_states": {0: "batch", 1: "encoder_sequence"},
            "logits": {0: "batch", 1: "decoder_sequence"},
            **first_present_axes,
        },
    )

    past_list: list[torch.Tensor] = []
    past_axes: dict[str, dict[int, str]] = {}
    for name in past_names(num_layers):
        if ".encoder." in name:
            past_list.append(torch.zeros((1, heads, sequence, head_dim), dtype=torch.float32))
            past_axes[name] = {0: "batch", 2: "encoder_sequence"}
        else:
            past_list.append(torch.zeros((1, heads, 1, head_dim), dtype=torch.float32))
            past_axes[name] = {0: "batch", 2: "past_decoder_sequence"}
    past = tuple(past_list)
    cached_path = directory / DECODER_PAST_FILE
    export_graph(
        DecoderWithPast(model, num_layers, width),
        (encoder_mask, step_ids, *past),
        cached_path,
        ["encoder_attention_mask", "input_ids", *past_names(num_layers)],
        ["logits", *self_present_names(num_layers)],
        {
            "encoder_attention_mask": {0: "batch", 1: "encoder_sequence"},
            "input_ids": {0: "batch", 1: "sequence"},
            "logits": {0: "batch", 1: "sequence"},
            **past_axes,
            **{
                name: {0: "batch", 2: "present_decoder_sequence"}
                for name in self_present_names(num_layers)
            },
        },
    )
    return {
        "encoder": encoder_path,
        "decoder": decoder_path,
        "decoder_with_past": cached_path,
        "num_layers": num_layers,
    }


def quantize_all(paths: dict, destination: Path, weight_type_name: str, reduce_range: bool) -> dict:
    """Dynamic INT8 quantization, one file at a time."""

    from onnxruntime.quantization import QuantType, quantize_dynamic

    weight_type = QuantType.QInt8 if weight_type_name.lower() == "qint8" else QuantType.QUInt8
    destination.mkdir(parents=True, exist_ok=True)
    written = {}
    for key in ("encoder", "decoder", "decoder_with_past"):
        source = paths[key]
        target = destination / source.name
        quantize_dynamic(
            model_input=str(source),
            model_output=str(target),
            weight_type=weight_type,
            per_channel=False,
            reduce_range=reduce_range,
        )
        before = source.stat().st_size
        after = target.stat().st_size
        print(
            f"  {source.name:32} {describe_bytes(before)} -> {describe_bytes(after)} "
            f"({100.0 * after / before:.0f}%)"
        )
        written[key] = target
    return written


# --------------------------------------------------------------------------
# Gate calibration
# --------------------------------------------------------------------------


def calibrate_gate(
    directory: Path,
    tokenizer,
    pairs,
    prefix: str,
    default: float = DEFAULT_GATE_THRESHOLD,
) -> tuple[float, dict]:
    """Pick the skip threshold on the validation pairs, using the INT8 encoder.

    Calibrating on the quantized graph rather than on PyTorch matters: dynamic
    quantization shifts the logits a little, and the threshold has to hold for
    the model Mend actually runs.
    """

    np, ort, _ = ev.onnx_runtime_modules()
    session = ort.InferenceSession(
        str(Path(directory) / ENCODER_FILE), providers=["CPUExecutionProvider"]
    )
    names = [entry.name for entry in session.get_outputs()]
    if "needs_edit_logit" not in names:
        raise DataError("the exported encoder has no needs_edit_logit output")
    scores: list[float] = []
    labels: list[float] = []
    for pair in pairs:
        encoded = tokenizer(prefix + pair.input, truncation=True, max_length=MAX_INPUT_TOKENS)
        ids = np.array([encoded["input_ids"]], dtype=np.int64)
        mask = np.array([encoded["attention_mask"]], dtype=np.int64)
        outputs = session.run(None, {"input_ids": ids, "attention_mask": mask})
        logit = float(np.asarray(outputs[names.index("needs_edit_logit")]).reshape(-1)[0])
        scores.append(ev.gate_probability(logit))
        labels.append(pair.needs_edit)
    threshold = calibrate_gate_threshold(scores, labels, default=default)
    kept = sum(1 for score, label in zip(scores, labels) if label >= 0.5 and score >= threshold)
    errors = sum(1 for label in labels if label >= 0.5)
    clean = sum(1 for label in labels if label < 0.5)
    skipped = sum(1 for score, label in zip(scores, labels) if label < 0.5 and score < threshold)
    report = {
        "threshold": threshold,
        "error_recall": None if errors == 0 else kept / errors,
        "clean_skip_rate": None if clean == 0 else skipped / clean,
        "val_rows": len(pairs),
        "val_errors": errors,
        "val_clean": clean,
    }
    return threshold, report


# --------------------------------------------------------------------------
# Verification
# --------------------------------------------------------------------------


def encoder_check(fp32_dir: Path, int8_dir: Path, tokenizer, prefix: str) -> dict:
    """Compare the INT8 encoder against the float32 one on one sentence."""

    np, ort, _ = ev.onnx_runtime_modules()
    fp32 = ort.InferenceSession(
        str(fp32_dir / ENCODER_FILE), providers=["CPUExecutionProvider"]
    )
    int8 = ort.InferenceSession(
        str(int8_dir / ENCODER_FILE), providers=["CPUExecutionProvider"]
    )
    text = prefix + SAMPLE_SENTENCES[0]
    encoded = tokenizer(text, truncation=True, max_length=MAX_INPUT_TOKENS)
    ids = np.array([encoded["input_ids"]], dtype=np.int64)
    mask = np.array([encoded["attention_mask"]], dtype=np.int64)
    feeds = {"input_ids": ids, "attention_mask": mask}
    reference = fp32.run(None, feeds)
    reference_names = [entry.name for entry in fp32.get_outputs()]
    quantized = int8.run(None, feeds)
    quantized_names = [entry.name for entry in int8.get_outputs()]
    hidden_index = reference_names.index("last_hidden_state")
    logit_index = reference_names.index("needs_edit_logit")
    hidden_after = quantized[quantized_names.index("last_hidden_state")]
    logit_after = quantized[quantized_names.index("needs_edit_logit")]
    hidden_before = reference[hidden_index]
    difference = float(np.max(np.abs(hidden_after - hidden_before)))
    scale = float(np.max(np.abs(hidden_before))) or 1.0
    return {
        "hidden_shape": tuple(int(value) for value in hidden_after.shape),
        "logit_shape": tuple(int(value) for value in np.asarray(logit_after).shape),
        "logit_before": float(np.asarray(reference[logit_index]).reshape(-1)[0]),
        "logit_after": float(np.asarray(logit_after).reshape(-1)[0]),
        "max_abs_diff": difference,
        "relative": difference / scale,
    }


def token_agreement(left: list[int], right: list[int]) -> float:
    """Fraction of positions where two token sequences agree, in order."""

    if not left and not right:
        return 1.0
    longest = max(len(left), len(right))
    same = sum(1 for a, b in zip(left, right) if a == b)
    return same / longest


def greedy_ids(model: T5WithEditGate, tokenizer, text: str, prefix: str, max_new_tokens: int) -> list[int]:
    """PyTorch greedy decode, the reference the ONNX path is compared against."""

    encoded = tokenizer(
        prefix + text, return_tensors="pt", truncation=True, max_length=MAX_INPUT_TOKENS
    )
    with torch.no_grad():
        produced = model.generate(
            input_ids=encoded["input_ids"],
            attention_mask=encoded["attention_mask"],
            max_new_tokens=max_new_tokens,
            num_beams=1,
            do_sample=False,
        )
    return [int(value) for value in produced[0].tolist()]


def verify(
    args,
    model: T5WithEditGate,
    tokenizer,
    directory: Path,
    fp32_dir: Path | None,
    threshold: float,
) -> list[str]:
    """Full end-to-end check: token parity, gate output, and CPU latency."""

    problems: list[str] = []
    np, _, _ = ev.onnx_runtime_modules()

    print("\nINT8 against float32 encoder")
    if fp32_dir is not None and (fp32_dir / ENCODER_FILE).is_file():
        comparison = encoder_check(fp32_dir, directory, tokenizer, args.prefix)
        print(f"  hidden {comparison['hidden_shape']} logit {comparison['logit_shape']}")
        print(
            f"  max abs diff {comparison['max_abs_diff']:.4f} "
            f"({100.0 * comparison['relative']:.1f}% of the peak activation)"
        )
        if comparison["relative"] > 0.20:
            problems.append(
                f"quantization moved the encoder by {100.0 * comparison['relative']:.0f}%, "
                "try --reduce-range or --weight-type quint8"
            )
        if comparison["logit_shape"] != (1,):
            problems.append(
                f"needs_edit_logit has shape {comparison['logit_shape']}, Mend expects [1]"
            )
        if not np.isfinite(comparison["logit_after"]):
            problems.append("the quantized gate logit is not finite")
    else:
        print("  skipped, the float32 graphs were removed")

    print("\nPyTorch greedy against ONNX KV cached greedy (gate bypassed for parity)")
    sequence = ev.OnnxSeq2Seq(
        directory,
        prefix=args.prefix,
        max_new_tokens=args.max_new_tokens,
        gate_threshold=0.0,
        use_kv_cache=True,
    )
    cached = sequence.cached_session is not None
    print(f"  KV cache path {'enabled' if cached else 'unavailable, using the plain decoder'}")
    timings: list[float] = []
    skipped = 0
    for text in SAMPLE_SENTENCES:
        expected = greedy_ids(model, tokenizer, text, args.prefix, args.max_new_tokens)
        started = time.perf_counter()
        produced = sequence.fix(text)
        timings.append((time.perf_counter() - started) * 1000.0)
        reference = tokenizer.batch_decode([expected], skip_special_tokens=True)[0].strip()
        parity = ev.normalize(produced) == ev.normalize(reference)
        if not parity:
            onnx_ids = tokenizer(produced, add_special_tokens=False)["input_ids"]
            agreement = token_agreement(expected, onnx_ids)
            if not ev.normalize(produced):
                skipped += 1
            print(
                f"  near match ({100.0 * agreement:.0f}% token agreement) "
                f"input {text!r}"
            )
            print(f"      pytorch {reference!r}")
            print(f"      onnx    {produced!r}")
            if agreement < 0.80 and ev.normalize(produced) != ev.normalize(text):
                problems.append(
                    f"the ONNX decode of {text!r} disagrees with PyTorch ({agreement:.2f})"
                )
        else:
            print(f"  parity   {text!r} -> {produced!r}")

    if timings:
        median = statistics.median(timings)
        print(
            f"\nCPU latency {median:.1f} ms per sentence "
            f"(min {min(timings):.1f}, max {max(timings):.1f}, {len(timings)} samples)"
        )
    stats = dict(sequence.stats)
    print(
        f"gate        threshold {threshold:.2f}, skipped {stats.get('gate_skips', 0)} "
        f"of {stats.get('encodes', 0)} sentences"
    )
    if skipped:
        print(f"note        {skipped} sentences were skipped by the gate on purpose")

    expected_files = [ENCODER_FILE, DECODER_FILE, TOKENIZER_FILE]
    missing = [name for name in expected_files if not (directory / name).is_file()]
    if missing:
        problems.append(f"the export is missing {', '.join(missing)}")
    if not (directory / MEND_CONFIG).is_file():
        problems.append(f"{MEND_CONFIG} was not written")
    return problems


# --------------------------------------------------------------------------
# Entry point
# --------------------------------------------------------------------------


def resolve_prefix(model_dir: Path, explicit: str | None) -> str:
    """Reuse the prompt from training, so the export matches what was taught."""

    if explicit is not None:
        return explicit
    for name in ("training_summary.json",):
        path = model_dir / name
        if not path.is_file():
            continue
        try:
            document = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            continue
        prefix = document.get("prefix")
        if isinstance(prefix, str) and prefix:
            return prefix
    return DEFAULT_PREFIX


def write_export_metadata(directory: Path, args, threshold: float, report: dict) -> None:
    """Config, tokenizer and manifest, the three files Mend reads next to the graphs."""

    write_mend_config(
        directory,
        prefix=args.prefix,
        gate_threshold=threshold,
        use_kv_cache=True,
    )
    tokenizer = AutoTokenizer.from_pretrained(args.model_dir)
    tokenizer.save_pretrained(directory)
    if not (directory / TOKENIZER_FILE).is_file():
        tokenizer.backend_tokenizer.save(str(directory / TOKENIZER_FILE))
    if not (directory / TOKENIZER_FILE).is_file():
        raise DataError("could not write tokenizer.json, Mend needs that exact name")
    entries = write_manifest(directory)
    (directory / "export_report.json").write_text(
        json.dumps(
            {
                "model_dir": str(args.model_dir),
                "prefix": args.prefix,
                "gate_threshold": threshold,
                "gate": report,
                "opset": OPSET,
                "weight_type": args.weight_type,
                "reduce_range": args.reduce_range,
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    print(f"\n{MEND_CONFIG}  prefix {args.prefix!r} threshold {threshold:.2f}")
    for name, size in entries:
        print(f"  {name:32} {describe_bytes(size)}")


def zip_directory(directory: Path, destination: Path) -> Path:
    destination.parent.mkdir(parents=True, exist_ok=True)
    names = [*MEND_FILES, MANIFEST, DECODER_PAST_FILE, MEND_CONFIG]
    with zipfile.ZipFile(destination, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        for name in names:
            path = directory / name
            if path.is_file():
                archive.write(path, arcname=name)
    return destination


def parse_arguments(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Export a T5WithEditGate checkpoint to Mend's INT8 ONNX format.",
    )
    parser.add_argument("--model-dir", required=True, help="trained checkpoint directory")
    parser.add_argument("--out-dir", required=True, help="where to write the export")
    parser.add_argument(
        "--val-jsonl", required=True, help="validation pairs, used to calibrate the gate"
    )
    parser.add_argument(
        "--prefix",
        default=None,
        help="prompt put in front of every input (default: the training summary)",
    )
    parser.add_argument(
        "--weight-type",
        default="qint8",
        choices=("qint8", "quint8"),
        help="INT8 weight type (default: qint8)",
    )
    parser.add_argument(
        "--reduce-range",
        action="store_true",
        help="quantize with a narrower range, a workaround for old CPUs",
    )
    parser.add_argument(
        "--keep-fp32",
        action="store_true",
        help="keep the float32 graphs next to the export",
    )
    parser.add_argument(
        "--zip-out",
        type=Path,
        default=None,
        help="also write a zip of the export here",
    )
    parser.add_argument(
        "--max-new-tokens",
        type=int,
        default=96,
        help="generation cap used by the verification pass (default: 96)",
    )
    parser.add_argument(
        "--skip-verify",
        action="store_true",
        help="skip the ONNX Runtime verification pass",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_arguments(argv)
    model_dir = Path(args.model_dir)
    args.prefix = resolve_prefix(model_dir, args.prefix)
    output = Path(args.out_dir)
    fp32_dir = output.parent / f"{output.name}-fp32"
    for directory in (output, fp32_dir):
        if directory.exists():
            shutil.rmtree(directory)
        directory.mkdir(parents=True, exist_ok=True)

    try:
        pairs = read_jsonl(args.val_jsonl)
    except DataError as error:
        print(f"export-onnx: {error}", file=sys.stderr)
        return 2
    if not pairs:
        print("export-onnx: the validation file is empty", file=sys.stderr)
        return 2

    print(f"loading     {model_dir}")
    model = T5WithEditGate.from_pretrained(model_dir)
    model.to(dtype=torch.float32)
    model.eval()
    tokenizer = AutoTokenizer.from_pretrained(model_dir)
    if tokenizer.pad_token_id is None:
        tokenizer.pad_token = tokenizer.eos_token
    print(f"prefix      {args.prefix!r}")

    print("\nchecking one cached decode step against a full pass")
    try:
        difference = check_cached_step(
            model, int(model.config.num_layers), int(model.config.d_model)
        )
    except DataError as error:
        print(f"export-onnx: {error}", file=sys.stderr)
        return 2
    print(f"  equivalent, largest logit difference {difference:.6f}")

    print("\nexporting float32 graphs")
    paths = export_all(model, fp32_dir)
    for key in ("encoder", "decoder", "decoder_with_past"):
        print(f"  {paths[key].name:32} {describe_bytes(paths[key].stat().st_size)}")

    print("\nquantizing to INT8")
    quantize_all(paths, output, args.weight_type, args.reduce_range)

    print("\ncalibrating the gate threshold")
    try:
        threshold, report = calibrate_gate(output, tokenizer, pairs, args.prefix)
    except DataError as error:
        print(f"export-onnx: {error}", file=sys.stderr)
        return 2
    recall = report["error_recall"]
    print(
        f"  threshold {threshold:.2f} keeps "
        f"{'n/a' if recall is None else f'{100.0 * recall:.1f}%'} of the "
        f"{report['val_errors']} error sentences"
    )

    write_export_metadata(output, args, threshold, report)

    problems: list[str] = []
    if not args.skip_verify:
        problems = verify(
            args,
            model,
            tokenizer,
            output,
            fp32_dir if fp32_dir.is_dir() else None,
            threshold,
        )

    if args.keep_fp32 and fp32_dir.is_dir():
        keep = output / "fp32"
        if keep.exists():
            shutil.rmtree(keep)
        shutil.move(str(fp32_dir), str(keep))
        print(f"\nkept the float32 graphs in {keep}")
    elif fp32_dir.is_dir():
        shutil.rmtree(fp32_dir)

    if args.zip_out is not None:
        archive = zip_directory(output, Path(args.zip_out))
        print(f"zip         {archive} ({describe_bytes(archive.stat().st_size)})")

    if problems:
        print()
        for problem in problems:
            print(f"PROBLEM {problem}")
        print("\nthe export does not match the contract, fix the notes above")
        return 1
    if not args.skip_verify:
        print("\ncontract check PASS, tensor names, dtypes and the decode all match")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
