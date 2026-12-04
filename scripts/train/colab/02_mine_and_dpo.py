"""Stage 2: mine hard negatives, then align the model with DPO.

Two phases in one headless script, so either half can be rerun on its own::

    python3 scripts/train/colab/02_mine_and_dpo.py \
        --sft-dir checkpoints/sft \
        --mine-clean-jsonl data/unseen_mine_clean.jsonl \
        --mine-error-jsonl data/unseen_mine_errors.jsonl \
        --output-dir checkpoints/dpo

Phase A (mining) asks the SFT model what it does on sentences it has never
seen. Two failures are worth a pair:

* a clean sentence the model rewrote: chosen is the original, rejected is the
  rewrite. These teach the model to stop inventing edits.
* an error sentence the model left alone, or fixed into something wrong: chosen
  is the target, rejected is what the model produced. These teach it to catch
  what it is missing.

Phase B trains DPO against a frozen copy of the SFT model, with `beta=0.1`, and
adds two regularisers so the alignment cannot break what stage 1 built:

* an SFT term on the chosen side (`sft_weight=0.1`), which keeps the language
  model close to the distribution it was trained on.
* the encoder gate loss (`gate_loss_weight=0.3`), which keeps the skip
  classifier calibrated. DPO only updates the decoder preferences, so without
  this term the gate would slowly stop matching the new behaviour.

The loop is written out in plain torch on purpose. `trl` changes its DPO API
between releases and quietly switches to reference free variants, and a silent
swap is worse than forty lines of arithmetic.
"""

from __future__ import annotations

import argparse
import json
import math
import random
import sys
import time
from pathlib import Path

import torch
from torch.nn import functional as F
from torch.utils.data import DataLoader, Dataset
from transformers import AutoTokenizer

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from colab_common import (  # noqa: E402
    DEFAULT_PREFIX,
    DataError,
    Pair,
    build_dpo_pair,
    mining_stats,
    normalize,
    read_jsonl,
    write_jsonl,
)
from model_with_gate import T5WithEditGate, freeze  # noqa: E402

IGNORE_INDEX = -100
WARMUP_RATIO = 0.03
WEIGHT_DECAY = 0.0
MAX_GRAD_NORM = 1.0


# --------------------------------------------------------------------------
# Phase A: hard negative mining
# --------------------------------------------------------------------------


def mine_pairs(
    model: T5WithEditGate,
    tokenizer,
    pairs: list[Pair],
    prefix: str,
    device: torch.device,
    batch_size: int = 64,
    max_input_length: int = 128,
    max_new_tokens: int = 96,
    use_bf16: bool = False,
) -> list[dict]:
    """Run batched greedy generation and keep the pairs where the model failed."""

    model.eval()
    mined: list[dict] = []
    for start in range(0, len(pairs), batch_size):
        batch = pairs[start : start + batch_size]
        prompts = [prefix + pair.input for pair in batch]
        encoded = tokenizer(
            prompts,
            return_tensors="pt",
            padding=True,
            truncation=True,
            max_length=max_input_length,
        ).to(device)
        with torch.no_grad(), torch.autocast(
            device_type=device.type, dtype=torch.bfloat16, enabled=use_bf16
        ):
            generated = model.generate(
                input_ids=encoded["input_ids"],
                attention_mask=encoded["attention_mask"],
                max_new_tokens=max_new_tokens,
                num_beams=1,
                do_sample=False,
            )
        outputs = tokenizer.batch_decode(generated, skip_special_tokens=True)
        for pair, output in zip(batch, outputs):
            row = build_dpo_pair(pair, output.strip())
            if row is not None:
                mined.append(row)
        done = min(start + batch_size, len(pairs))
        print(f"  mined {len(mined):5d} pairs from {done}/{len(pairs)} sentences", end="\r")
    print()
    model.train()
    return mined


def run_mining(args, tokenizer, device, use_bf16) -> list[dict]:
    sources: list[Pair] = []
    clean_scanned = 0
    error_scanned = 0
    for path in (args.mine_clean_jsonl, args.mine_error_jsonl):
        if path is None:
            continue
        pairs = read_jsonl(path)
        clean_scanned += sum(1 for pair in pairs if pair.is_clean)
        error_scanned += sum(1 for pair in pairs if not pair.is_clean)
        print(f"mining source {path}: {len(pairs)} sentences")
        sources.extend(pairs)
    if not sources:
        raise DataError("pass --mine-clean-jsonl, --mine-error-jsonl, or both")

    model = T5WithEditGate.from_pretrained(args.sft_dir)
    model.to(device)
    mined = mine_pairs(
        model,
        tokenizer,
        sources,
        args.prefix,
        device,
        batch_size=args.mine_batch_size,
        max_input_length=args.max_length,
        max_new_tokens=args.max_new_tokens,
        use_bf16=use_bf16,
    )
    stats = mining_stats(mined, clean_scanned=clean_scanned, error_scanned=error_scanned)
    print(
        f"mined {stats['mined']} pairs: {stats['false_positives']} false positives "
        f"of {clean_scanned} clean sentences, {stats['misses']} misses "
        f"of {error_scanned} error sentences"
    )
    for row in mined[:3]:
        print(f"  {row['kind']}: {row['input']!r}")
        print(f"      chosen   {row['chosen']!r}")
        print(f"      rejected {row['rejected']!r}")
    write_jsonl(args.mined_out, mined)
    print(f"wrote {args.mined_out}")
    return mined


# --------------------------------------------------------------------------
# Phase B: DPO
# --------------------------------------------------------------------------


class PreferenceDataset(Dataset):
    """Prompt plus the two candidate completions, tokenised."""

    def __init__(
        self,
        rows: list[dict],
        tokenizer,
        prefix: str,
        max_length: int,
    ) -> None:
        self.rows = []
        for row in rows:
            source = tokenizer(
                prefix + row["input"],
                truncation=True,
                max_length=max_length,
                add_special_tokens=True,
            )
            chosen = tokenizer(
                row["chosen"],
                truncation=True,
                max_length=max_length,
                add_special_tokens=True,
            )
            rejected = tokenizer(
                row["rejected"],
                truncation=True,
                max_length=max_length,
                add_special_tokens=True,
            )
            if not source["input_ids"] or not chosen["input_ids"] or not rejected["input_ids"]:
                continue
            needs_edit = 0.0 if normalize(row["chosen"]) == normalize(row["input"]) else 1.0
            self.rows.append(
                {
                    "input_ids": list(source["input_ids"]),
                    "attention_mask": list(source["attention_mask"]),
                    "chosen_labels": list(chosen["input_ids"]),
                    "rejected_labels": list(rejected["input_ids"]),
                    "needs_edit": needs_edit,
                }
            )

    def __len__(self) -> int:
        return len(self.rows)

    def __getitem__(self, index: int) -> dict:
        return self.rows[index]


def _pad(token_rows: list[list[int]], width: int, fill: int) -> torch.Tensor:
    tensor = torch.full((len(token_rows), width), fill, dtype=torch.long)
    for index, row in enumerate(token_rows):
        tensor[index, : len(row)] = torch.tensor(row)
    return tensor


def make_collator(pad_token_id: int):
    def collate(rows: list[dict]) -> dict:
        width = max(len(row["input_ids"]) for row in rows)
        chosen_width = max(len(row["chosen_labels"]) for row in rows)
        rejected_width = max(len(row["rejected_labels"]) for row in rows)
        return {
            "input_ids": _pad([row["input_ids"] for row in rows], width, pad_token_id),
            "attention_mask": _pad(
                [row["attention_mask"] for row in rows], width, 0
            ),
            "chosen_labels": _pad(
                [row["chosen_labels"] for row in rows], chosen_width, IGNORE_INDEX
            ),
            "rejected_labels": _pad(
                [row["rejected_labels"] for row in rows], rejected_width, IGNORE_INDEX
            ),
            "needs_edit": torch.tensor(
                [row["needs_edit"] for row in rows], dtype=torch.float32
            ),
        }

    return collate


def score_sequence(model: T5WithEditGate, batch: dict, labels: torch.Tensor) -> dict:
    """Sum of token log probabilities for one completion under `model`."""

    result = model(
        input_ids=batch["input_ids"],
        attention_mask=batch["attention_mask"],
        labels=labels,
    )
    log_probs = F.log_softmax(result["logits"].float(), dim=-1)
    mask = (labels != IGNORE_INDEX).float()
    gathered = log_probs.gather(-1, labels.clamp(min=0).unsqueeze(-1)).squeeze(-1)
    total = (gathered * mask).sum(dim=1)
    return {"log_prob": total, "lm_loss": result["lm_loss"], "result": result}


def dpo_loss(
    policy_chosen: torch.Tensor,
    policy_rejected: torch.Tensor,
    reference_chosen: torch.Tensor,
    reference_rejected: torch.Tensor,
    beta: float,
) -> torch.Tensor:
    """`-log sigmoid(beta * margin)`, averaged over the batch.

    Mirrors `colab_common.dpo_loss_value`, which is the plain Python version the
    unit tests check.
    """

    margin = (policy_chosen - policy_rejected) - (
        reference_chosen - reference_rejected
    )
    return -F.logsigmoid(beta * margin).mean()


def run_dpo(args, tokenizer, device, use_bf16) -> int:
    rows = []
    try:
        with open(args.mined_jsonl, encoding="utf-8") as handle:
            for number, line in enumerate(handle, start=1):
                if not line.strip():
                    continue
                try:
                    rows.append(json.loads(line))
                except json.JSONDecodeError as error:
                    raise DataError(f"{args.mined_jsonl}:{number}: {error}") from error
    except OSError as error:
        print(f"mine-dpo: {error}", file=sys.stderr)
        return 2
    if not rows:
        print(f"mine-dpo: no pairs in {args.mined_jsonl}", file=sys.stderr)
        return 2
    required = ("input", "chosen", "rejected")
    missing = [
        index
        for index, row in enumerate(rows)
        if not all(isinstance(row.get(key), str) and row.get(key) for key in required)
    ]
    if missing:
        raise DataError(
            f"{args.mined_jsonl}: row {missing[0] + 1} needs string `input`, `chosen` and `rejected`"
        )

    data = PreferenceDataset(rows, tokenizer, args.prefix, args.max_length)
    if not len(data):
        print("mine-dpo: tokenising left no usable pairs", file=sys.stderr)
        return 2

    policy = T5WithEditGate.from_pretrained(args.sft_dir).to(device)
    reference = freeze(T5WithEditGate.from_pretrained(args.sft_dir).to(device))
    policy.train()

    collate = make_collator(tokenizer.pad_token_id)
    loader = DataLoader(
        data,
        batch_size=args.batch_size,
        shuffle=True,
        collate_fn=collate,
        num_workers=args.num_workers,
        pin_memory=device.type == "cuda",
    )

    backbone_params = [p for p in policy.base_model.parameters() if p.requires_grad]
    gate_params = [p for p in policy.edit_gate.parameters() if p.requires_grad]
    trainable = backbone_params + gate_params
    optimizer = torch.optim.AdamW(
        [
            {"params": backbone_params, "lr": args.lr},
            {"params": gate_params, "lr": args.lr * 5.0},
        ],
        weight_decay=WEIGHT_DECAY,
    )
    steps_per_epoch = max(1, math.ceil(len(loader) / max(1, args.grad_accum)))
    total_steps = max(1, int(math.ceil(steps_per_epoch * args.epochs)))
    warmup = int(total_steps * WARMUP_RATIO)
    scheduler = torch.optim.lr_scheduler.LambdaLR(
        optimizer,
        lambda step: (step + 1) / max(1, warmup)
        if step < warmup
        else max(1, total_steps - step) / max(1, total_steps - warmup),
    )

    print(
        f"dpo         {len(data)} pairs, beta {args.beta}, lr {args.lr}, "
        f"{total_steps} optimizer steps"
    )
    print(
        f"weights     dpo 1.0, sft {args.sft_weight}, gate {args.gate_loss_weight}"
    )
    started = time.perf_counter()
    step = 0
    for epoch in range(1, int(math.ceil(args.epochs)) + 1):
        running = {"loss": 0.0, "dpo": 0.0, "sft": 0.0, "gate": 0.0, "margin": 0.0}
        seen = 0
        optimizer.zero_grad(set_to_none=True)
        for index, batch in enumerate(loader):
            moved = {name: tensor.to(device) for name, tensor in batch.items()}
            with torch.autocast(
                device_type=device.type, dtype=torch.bfloat16, enabled=use_bf16
            ):
                chosen = score_sequence(policy, moved, moved["chosen_labels"])
                rejected = score_sequence(policy, moved, moved["rejected_labels"])
                with torch.no_grad():
                    reference_chosen = score_sequence(
                        reference, moved, moved["chosen_labels"]
                    )
                    reference_rejected = score_sequence(
                        reference, moved, moved["rejected_labels"]
                    )
                preference = dpo_loss(
                    chosen["log_prob"],
                    rejected["log_prob"],
                    reference_chosen["log_prob"],
                    reference_rejected["log_prob"],
                    args.beta,
                )
                gate = F.binary_cross_entropy_with_logits(
                    chosen["result"]["needs_edit_logit"], moved["needs_edit"]
                )
                loss = (
                    preference
                    + args.sft_weight * chosen["lm_loss"]
                    + args.gate_loss_weight * gate
                )
            (loss / max(1, args.grad_accum)).backward()
            running["loss"] += float(loss)
            running["dpo"] += float(preference)
            running["sft"] += float(chosen["lm_loss"])
            running["gate"] += float(gate)
            running["margin"] += float(
                (chosen["log_prob"] - rejected["log_prob"]).mean()
            )
            seen += 1
            if (index + 1) % max(1, args.grad_accum) == 0:
                torch.nn.utils.clip_grad_norm_(trainable, MAX_GRAD_NORM)
                optimizer.step()
                scheduler.step()
                optimizer.zero_grad(set_to_none=True)
                step += 1
                if args.log_every > 0 and step % args.log_every == 0:
                    print(
                        f"epoch {epoch} step {step}/{total_steps} "
                        f"loss {running['loss'] / seen:.4f} "
                        f"dpo {running['dpo'] / seen:.4f} "
                        f"sft {running['sft'] / seen:.4f} "
                        f"gate {running['gate'] / seen:.4f} "
                        f"chosen-rejected {running['margin'] / seen:+.4f}"
                    )
        if len(loader) % max(1, args.grad_accum) != 0:
            torch.nn.utils.clip_grad_norm_(trainable, MAX_GRAD_NORM)
            optimizer.step()
            scheduler.step()
            optimizer.zero_grad(set_to_none=True)
            step += 1
        print(
            f"\nepoch {epoch} done in {time.perf_counter() - started:.0f}s "
            f"mean loss {running['loss'] / max(1, seen):.4f} "
            f"chosen-rejected margin {running['margin'] / max(1, seen):+.4f}"
        )

    output = Path(args.output_dir)
    policy.to(dtype=torch.float32)
    policy.save_pretrained(output)
    tokenizer.save_pretrained(output)
    summary = {
        "stage": "dpo",
        "sft_dir": str(args.sft_dir),
        "prefix": args.prefix,
        "beta": args.beta,
        "lr": args.lr,
        "epochs": args.epochs,
        "batch_size": args.batch_size,
        "grad_accum": args.grad_accum,
        "sft_weight": args.sft_weight,
        "gate_loss_weight": args.gate_loss_weight,
        "max_length": args.max_length,
        "seed": args.seed,
        "pairs": len(data),
        "mined_jsonl": str(args.mined_jsonl),
    }
    (output / "training_summary.json").write_text(
        json.dumps(summary, indent=2) + "\n", encoding="utf-8"
    )
    print(f"saved {output}")
    print("next: python3 scripts/train/colab/03_export_onnx.py --model-dir <that dir> ...")
    return 0


# --------------------------------------------------------------------------
# Entry point
# --------------------------------------------------------------------------


def resolve_prefix(sft_dir: Path | str, explicit: str | None) -> str:
    """Take the prompt from the SFT run, so training and inference cannot drift."""

    if explicit is not None:
        return explicit
    summary = Path(sft_dir) / "training_summary.json"
    if summary.is_file():
        try:
            document = json.loads(summary.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return DEFAULT_PREFIX
        prefix = document.get("prefix")
        if isinstance(prefix, str) and prefix:
            return prefix
    return DEFAULT_PREFIX


def parse_arguments(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Mine hard negatives with the SFT model, then run DPO.",
    )
    parser.add_argument("--sft-dir", required=True, help="stage 1 checkpoint")
    parser.add_argument(
        "--output-dir", required=True, help="where to save the aligned model"
    )
    parser.add_argument(
        "--mine-clean-jsonl",
        type=Path,
        default=None,
        help="unseen clean sentences, mined for false positives",
    )
    parser.add_argument(
        "--mine-error-jsonl",
        type=Path,
        default=None,
        help="unseen error sentences, mined for misses",
    )
    parser.add_argument(
        "--mined-out",
        type=Path,
        default=None,
        help="where phase A writes the pairs (default: <output-dir>/mined_dpo_pairs.jsonl)",
    )
    parser.add_argument(
        "--mined-jsonl",
        type=Path,
        default=None,
        help="pairs for phase B (default: the --mined-out file)",
    )
    parser.add_argument(
        "--skip-mining",
        action="store_true",
        help="run only phase B against an existing --mined-jsonl",
    )
    parser.add_argument(
        "--prefix",
        default=None,
        help="prompt in front of each input (default: the stage 1 training summary)",
    )
    parser.add_argument("--beta", type=float, default=0.1, help="DPO temperature (default: 0.1)")
    parser.add_argument("--lr", type=float, default=2e-5, help="learning rate (default: 2e-5)")
    parser.add_argument("--epochs", type=float, default=1.0, help="epochs (default: 1)")
    parser.add_argument("--batch-size", type=int, default=8, help="batch size (default: 8)")
    parser.add_argument(
        "--grad-accum", type=int, default=2, help="gradient accumulation steps (default: 2)"
    )
    parser.add_argument(
        "--sft-weight",
        type=float,
        default=0.1,
        help="weight of the SFT term on the chosen side (default: 0.1)",
    )
    parser.add_argument(
        "--gate-loss-weight",
        type=float,
        default=0.3,
        help="weight of the encoder gate loss (default: 0.3)",
    )
    parser.add_argument(
        "--max-length", type=int, default=128, help="token limit per side (default: 128)"
    )
    parser.add_argument(
        "--max-new-tokens",
        type=int,
        default=96,
        help="generation cap while mining (default: 96)",
    )
    parser.add_argument(
        "--mine-batch-size",
        type=int,
        default=64,
        help="sentences per generation batch while mining (default: 64)",
    )
    parser.add_argument("--seed", type=int, default=42, help="random seed (default: 42)")
    parser.add_argument("--num-workers", type=int, default=2, help="loader workers (default: 2)")
    parser.add_argument(
        "--log-every",
        type=int,
        default=25,
        help="print a line every N optimizer steps (default: 25)",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_arguments(argv)
    random.seed(args.seed)
    torch.manual_seed(args.seed)

    output = Path(args.output_dir)
    if args.mined_out is None:
        args.mined_out = output / "mined_dpo_pairs.jsonl"
    if args.mined_jsonl is None:
        args.mined_jsonl = args.mined_out
    args.prefix = resolve_prefix(args.sft_dir, args.prefix)

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    use_bf16 = (
        device.type == "cuda"
        and torch.cuda.get_device_capability(0)[0] >= 8
        and torch.cuda.is_bf16_supported()
    )

    tokenizer = AutoTokenizer.from_pretrained(args.sft_dir)
    if tokenizer.pad_token_id is None:
        tokenizer.pad_token = tokenizer.eos_token
    print(f"device      {device}")
    print(f"prefix      {args.prefix!r}")

    try:
        if not args.skip_mining:
            run_mining(args, tokenizer, device, use_bf16)
        elif not Path(args.mined_jsonl).is_file():
            print(
                f"mine-dpo: --skip-mining needs a pairs file, {args.mined_jsonl} is missing",
                file=sys.stderr,
            )
            return 2
        return run_dpo(args, tokenizer, device, use_bf16)
    except DataError as error:
        print(f"mine-dpo: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
