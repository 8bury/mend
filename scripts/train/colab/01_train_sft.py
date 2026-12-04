"""Stage 1: supervised fine tuning of a T5 correction model with an edit gate.

Headless, so it runs the same from a Colab cell, an SSH session or a queue::

    python3 scripts/train/colab/01_train_sft.py \
        --train-jsonl data/train.jsonl \
        --val-jsonl data/val.jsonl \
        --output-dir checkpoints/sft

Precision notes, because T5 is unusually fussy here:

* The model is loaded and saved in float32.
* Training runs under bf16 autocast when the GPU supports it. Blackwell, Hopper
  and Ampere all do, so an A100 or an L4 gets the speed for free.
* fp16 is never used. T5 overflows in fp16 and the loss turns into NaN within a
  few dozen steps, which is why `torch.cuda.amp.GradScaler` does not appear in
  this script at all.

The gate is trained in the same pass as the language model: every row carries
`needs_edit` (0.0 for a sentence that is already correct, 1.0 for one that
needs a fix), and the loss is `lm_loss + gate_loss_weight * BCE(gate, needs_edit)`.
Validation reports the language model loss and how well the gate separates the
two classes, which is the number that decides the skip threshold later.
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
from torch.utils.data import DataLoader, Dataset
from transformers import AutoTokenizer

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from colab_common import (  # noqa: E402
    DEFAULT_PREFIX,
    DataError,
    Pair,
    gate_report,
    read_jsonl,
)
from model_with_gate import T5WithEditGate  # noqa: E402

DEFAULT_BASE_MODEL = "grammarly/coedit-base"
IGNORE_INDEX = -100
WARMUP_RATIO = 0.06
WEIGHT_DECAY = 0.01
MAX_GRAD_NORM = 1.0


class CorrectionDataset(Dataset):
    """Tokenised rows, built by hand so the script needs no `datasets` install."""

    def __init__(
        self,
        pairs: list[Pair],
        tokenizer,
        prefix: str,
        max_length: int,
    ) -> None:
        self.rows = []
        for pair in pairs:
            source = tokenizer(
                prefix + pair.input,
                truncation=True,
                max_length=max_length,
                add_special_tokens=True,
            )
            target = tokenizer(
                pair.target,
                truncation=True,
                max_length=max_length,
                add_special_tokens=True,
            )
            if not source["input_ids"] or not target["input_ids"]:
                continue
            self.rows.append(
                {
                    "input_ids": list(source["input_ids"]),
                    "attention_mask": list(source["attention_mask"]),
                    "labels": list(target["input_ids"]),
                    "needs_edit": pair.needs_edit,
                }
            )

    def __len__(self) -> int:
        return len(self.rows)

    def __getitem__(self, index: int) -> dict:
        return self.rows[index]


def make_collator(pad_token_id: int):
    """Pad inputs on the right and labels with `IGNORE_INDEX`, in plain torch."""

    def collate(rows: list[dict]) -> dict:
        width = max(len(row["input_ids"]) for row in rows)
        label_width = max(len(row["labels"]) for row in rows)
        input_ids = torch.full((len(rows), width), pad_token_id, dtype=torch.long)
        attention_mask = torch.zeros((len(rows), width), dtype=torch.long)
        labels = torch.full((len(rows), label_width), IGNORE_INDEX, dtype=torch.long)
        for index, row in enumerate(rows):
            length = len(row["input_ids"])
            input_ids[index, :length] = torch.tensor(row["input_ids"])
            attention_mask[index, :length] = torch.tensor(row["attention_mask"])
            label_length = len(row["labels"])
            labels[index, :label_length] = torch.tensor(row["labels"])
        needs_edit = torch.tensor(
            [row["needs_edit"] for row in rows], dtype=torch.float32
        )
        return {
            "input_ids": input_ids,
            "attention_mask": attention_mask,
            "labels": labels,
            "needs_edit": needs_edit,
        }

    return collate


def warmup_lambda(step: int, warmup: int, total: int) -> float:
    """Linear warmup then linear decay, which keeps T5 from diverging at 1e-4."""

    if warmup > 0 and step < warmup:
        return (step + 1) / warmup
    remaining = max(total - step, 1)
    span = max(total - warmup, 1)
    return min(1.0, remaining / span)


def batch_to_device(batch: dict, device: torch.device) -> dict:
    return {name: tensor.to(device) for name, tensor in batch.items()}


def device_label(device: torch.device, use_bf16: bool) -> str:
    """Readable name for the log, without a second device description later."""

    if device.type != "cuda":
        return "cpu"
    name = torch.cuda.get_device_name(0)
    return f"{name}{'' if use_bf16 else ' (no bf16 support, float32)'}"


def evaluate(model: T5WithEditGate, loader: DataLoader, device) -> dict:
    """Mean language model loss plus the gate scores and labels for metrics."""

    model.eval()
    losses: list[float] = []
    scores: list[float] = []
    labels: list[float] = []
    with torch.no_grad():
        for batch in loader:
            moved = batch_to_device(batch, device)
            result = model(
                input_ids=moved["input_ids"],
                attention_mask=moved["attention_mask"],
                labels=moved["labels"],
                needs_edit=moved["needs_edit"],
            )
            losses.append(float(result["lm_loss"]))
            scores.extend(float(value) for value in torch.sigmoid(result["needs_edit_logit"]))
            labels.extend(float(value) for value in moved["needs_edit"])
    model.train()
    mean_loss = sum(losses) / len(losses) if losses else float("nan")
    return {"lm_loss": mean_loss, "scores": scores, "labels": labels}


def format_gate(gate: dict) -> str:
    """One line per threshold, plus the ROC-AUC above them."""

    lines = []
    auc = gate["roc_auc"]
    lines.append(f"  gate ROC-AUC     {'n/a' if auc is None else f'{auc:.4f}'}")
    lines.append("  threshold  accuracy   recall   clean FP")
    for row in gate["rows"]:
        accuracy = row["accuracy"]
        recall = row["recall"]
        false_positive = row["false_positive_rate"]
        lines.append(
            "  {threshold:9.2f}  {accuracy:8}  {recall:7}  {false_positive:8}".format(
                threshold=row["threshold"],
                accuracy="-" if accuracy is None else f"{accuracy:.4f}",
                recall="-" if recall is None else f"{recall:6.2f}%",
                false_positive="-" if false_positive is None else f"{false_positive:7.2f}%",
            )
        )
    return "\n".join(lines)


def parse_arguments(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Fine tune a T5 correction model with an edit gate.",
    )
    parser.add_argument(
        "--base-model",
        default=DEFAULT_BASE_MODEL,
        help=f"hub id or local directory to start from (default: {DEFAULT_BASE_MODEL})",
    )
    parser.add_argument("--train-jsonl", required=True, help="training pairs")
    parser.add_argument("--val-jsonl", required=True, help="validation pairs")
    parser.add_argument("--output-dir", required=True, help="where to save the model")
    parser.add_argument(
        "--prefix",
        default=DEFAULT_PREFIX,
        help=f"prompt put in front of every input (default: {DEFAULT_PREFIX!r})",
    )
    parser.add_argument("--epochs", type=float, default=2.0, help="epochs (default: 2)")
    parser.add_argument("--lr", type=float, default=1e-4, help="learning rate (default: 1e-4)")
    parser.add_argument("--batch-size", type=int, default=32, help="batch size (default: 32)")
    parser.add_argument(
        "--grad-accum", type=int, default=2, help="gradient accumulation steps (default: 2)"
    )
    parser.add_argument(
        "--gate-loss-weight",
        type=float,
        default=0.3,
        help="weight of the gate loss next to the language model loss (default: 0.3)",
    )
    parser.add_argument(
        "--max-length", type=int, default=128, help="token limit per side (default: 128)"
    )
    parser.add_argument("--seed", type=int, default=42, help="random seed (default: 42)")
    parser.add_argument(
        "--num-workers", type=int, default=2, help="data loader workers (default: 2)"
    )
    parser.add_argument(
        "--log-every",
        type=int,
        default=50,
        help="print a training line every N optimizer steps (default: 50)",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_arguments(argv)
    random.seed(args.seed)
    torch.manual_seed(args.seed)

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    use_bf16 = (
        device.type == "cuda"
        and torch.cuda.get_device_capability(0)[0] >= 8
        and torch.cuda.is_bf16_supported()
    )

    try:
        train_pairs = read_jsonl(args.train_jsonl)
        val_pairs = read_jsonl(args.val_jsonl)
    except DataError as error:
        print(f"train-sft: {error}", file=sys.stderr)
        return 2
    if not train_pairs or not val_pairs:
        print("train-sft: the train and val files both need at least one row", file=sys.stderr)
        return 2

    print(f"device      {device_label(device, use_bf16)}")
    print(f"precision   {'bf16 autocast, weights in float32' if use_bf16 else 'float32'}")
    print(f"train/val   {len(train_pairs)} / {len(val_pairs)} pairs")
    clean_share = sum(1 for pair in train_pairs if pair.is_clean) / len(train_pairs)
    print(f"clean share {100.0 * clean_share:.1f}% of the training pairs")

    tokenizer = AutoTokenizer.from_pretrained(args.base_model)
    if tokenizer.pad_token_id is None:
        tokenizer.pad_token = tokenizer.eos_token

    model = T5WithEditGate.from_pretrained(
        args.base_model, gate_loss_weight=args.gate_loss_weight
    )
    model.to(device)
    model.train()

    train_data = CorrectionDataset(train_pairs, tokenizer, args.prefix, args.max_length)
    val_data = CorrectionDataset(val_pairs, tokenizer, args.prefix, args.max_length)
    if not len(train_data) or not len(val_data):
        print("train-sft: tokenising left no usable rows", file=sys.stderr)
        return 2

    collate = make_collator(tokenizer.pad_token_id)
    train_loader = DataLoader(
        train_data,
        batch_size=args.batch_size,
        shuffle=True,
        collate_fn=collate,
        num_workers=args.num_workers,
        pin_memory=device.type == "cuda",
        drop_last=False,
    )
    val_loader = DataLoader(
        val_data,
        batch_size=args.batch_size,
        shuffle=False,
        collate_fn=collate,
        num_workers=args.num_workers,
        pin_memory=device.type == "cuda",
    )

    steps_per_epoch = max(1, math.ceil(len(train_loader) / max(1, args.grad_accum)))
    total_steps = max(1, int(math.ceil(steps_per_epoch * args.epochs)))
    warmup = int(total_steps * WARMUP_RATIO)

    backbone_params = [p for p in model.base_model.parameters() if p.requires_grad]
    gate_params = [p for p in model.edit_gate.parameters() if p.requires_grad]
    optimizer = torch.optim.AdamW(
        [
            {"params": backbone_params, "lr": args.lr},
            {"params": gate_params, "lr": args.lr * 10.0},
        ],
        weight_decay=WEIGHT_DECAY,
    )
    scheduler = torch.optim.lr_scheduler.LambdaLR(
        optimizer, lambda step: warmup_lambda(step, warmup, total_steps)
    )

    print(f"steps       {total_steps} optimizer steps, {warmup} warmup")
    started = time.perf_counter()
    step = 0
    for epoch in range(1, int(math.ceil(args.epochs)) + 1):
        epoch_loss = 0.0
        epoch_gate = 0.0
        seen = 0
        optimizer.zero_grad(set_to_none=True)
        for index, batch in enumerate(train_loader):
            moved = batch_to_device(batch, device)
            with torch.autocast(
                device_type=device.type, dtype=torch.bfloat16, enabled=use_bf16
            ):
                result = model(
                    input_ids=moved["input_ids"],
                    attention_mask=moved["attention_mask"],
                    labels=moved["labels"],
                    needs_edit=moved["needs_edit"],
                )
            loss = result["loss"] / max(1, args.grad_accum)
            loss.backward()
            epoch_loss += float(result["lm_loss"])
            epoch_gate += float(result["gate_loss"])
            seen += 1
            if (index + 1) % max(1, args.grad_accum) == 0:
                torch.nn.utils.clip_grad_norm_(model.parameters(), MAX_GRAD_NORM)
                optimizer.step()
                scheduler.step()
                optimizer.zero_grad(set_to_none=True)
                step += 1
                if args.log_every > 0 and step % args.log_every == 0:
                    print(
                        f"epoch {epoch} step {step}/{total_steps} "
                        f"lm {epoch_loss / seen:.4f} gate {epoch_gate / seen:.4f} "
                        f"lr {scheduler.get_last_lr()[0]:.2e}"
                    )
        if len(train_loader) % max(1, args.grad_accum) != 0:
            torch.nn.utils.clip_grad_norm_(model.parameters(), MAX_GRAD_NORM)
            optimizer.step()
            scheduler.step()
            optimizer.zero_grad(set_to_none=True)
            step += 1

        metrics = evaluate(model, val_loader, device)
        gate = gate_report(metrics["scores"], metrics["labels"])
        print(
            f"\nepoch {epoch} done in {time.perf_counter() - started:.0f}s "
            f"train lm {epoch_loss / max(1, seen):.4f} "
            f"train gate {epoch_gate / max(1, seen):.4f} "
            f"val lm {metrics['lm_loss']:.4f}"
        )
        print(format_gate(gate))

    output = Path(args.output_dir)
    model.to(dtype=torch.float32)
    model.save_pretrained(output)
    tokenizer.save_pretrained(output)

    final_metrics = evaluate(model, val_loader, device)
    final_gate = gate_report(final_metrics["scores"], final_metrics["labels"])
    summary = {
        "stage": "sft",
        "base_model": args.base_model,
        "prefix": args.prefix,
        "gate_loss_weight": args.gate_loss_weight,
        "epochs": args.epochs,
        "lr": args.lr,
        "batch_size": args.batch_size,
        "grad_accum": args.grad_accum,
        "max_length": args.max_length,
        "seed": args.seed,
        "train_pairs": len(train_pairs),
        "val_pairs": len(val_pairs),
        "precision": "bf16" if use_bf16 else "float32",
        "val_lm_loss": final_metrics["lm_loss"],
        "gate": final_gate,
    }
    (output / "training_summary.json").write_text(
        json.dumps(summary, indent=2) + "\n", encoding="utf-8"
    )

    print(f"\nsaved {output}")
    print("next: python3 scripts/train/colab/02_mine_and_dpo.py --sft-dir <that dir> ...")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
