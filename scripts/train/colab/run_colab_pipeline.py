"""End-to-end Colab runner for Mend v1 (SFT -> Hard-Negative Mining & DPO -> INT8 KV-Cached ONNX -> Multi-Suite Eval).

Designed to be invoked on a Colab A100/L4 VM via `colab exec --timeout 0`:

    colab upload -s mend-v1 scripts/train/artifacts/mend-v1-bundle.tar.gz /content/mend-v1-bundle.tar.gz
    colab exec -s mend-v1 --timeout 0 -f scripts/train/colab/run_colab_pipeline.py
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tarfile
import time
from pathlib import Path

WORK = Path("/content/mend")
BUNDLE = Path("/content/mend-v1-bundle.tar.gz")
VARIANT = os.environ.get("MEND_VARIANT", "base").strip().lower()
PREFIX = "Fix grammatical errors in this sentence: "

VARIANTS = {
    "base": {
        "base_model": "google/flan-t5-base",
        "prefix": "Fix grammatical errors in this sentence: ",
        "sft_batch": 32,
        "sft_accum": 2,
        "sft_batch_16gb": 16,
        "sft_accum_16gb": 4,
        "sft_lr": 1.5e-4,
        "sft_epochs": 2,
        "dpo_batch": 16,
        "dpo_accum": 2,
        "dpo_batch_16gb": 8,
        "dpo_accum_16gb": 4,
        "dpo_lr": 2e-5,
        "mine_batch": 128,
        "mine_batch_16gb": 64,
    },
    "small": {
        "base_model": "Unbabel/gec-t5_small",
        "prefix": "gec: ",
        "sft_batch": 64,
        "sft_accum": 1,
        "sft_batch_16gb": 32,
        "sft_accum_16gb": 2,
        "sft_lr": 1e-4,
        "sft_epochs": 2,
        "dpo_batch": 32,
        "dpo_accum": 1,
        "dpo_batch_16gb": 16,
        "dpo_accum_16gb": 2,
        "dpo_lr": 2e-5,
        "mine_batch": 256,
        "mine_batch_16gb": 128,
    },
}


def run(cmd: list[str], cwd: Path | None = None) -> None:
    print(f"\n>>> {' '.join(cmd)}", flush=True)
    env = dict(os.environ)
    env["PYTHONUNBUFFERED"] = "1"
    log_path = WORK / "run.log"
    proc = subprocess.Popen(
        cmd,
        cwd=str(cwd) if cwd else None,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
    )
    assert proc.stdout is not None
    with log_path.open("a", encoding="utf-8") as log_fh:
        log_fh.write(f"\n>>> {' '.join(cmd)}\n")
        for line in proc.stdout:
            sys.stdout.write(line)
            sys.stdout.flush()
            log_fh.write(line)
            log_fh.flush()
    code = proc.wait()
    if code != 0:
        raise subprocess.CalledProcessError(code, cmd)


def setup_env() -> None:
    if not BUNDLE.is_file():
        raise FileNotFoundError(f"Missing bundle at {BUNDLE}")
    if WORK.exists():
        shutil.rmtree(WORK)
    WORK.mkdir(parents=True, exist_ok=True)
    print(f"Extracting {BUNDLE} -> {WORK}...", flush=True)
    with tarfile.open(BUNDLE, "r:gz") as tf:
        tf.extractall(WORK)

    run(
        [
            sys.executable,
            "-m",
            "pip",
            "install",
            "-q",
            "onnx",
            "onnxruntime",
        ]
    )

    import torch
    import transformers

    print(
        f"PyTorch {torch.__version__} | transformers {transformers.__version__} | "
        f"CUDA={torch.cuda.is_available()} | "
        f"GPU={torch.cuda.get_device_name(0) if torch.cuda.is_available() else 'none'} | "
        f"BF16={torch.cuda.is_bf16_supported() if torch.cuda.is_available() else False}",
        flush=True,
    )


def run_variant(name: str) -> None:
    import torch

    cfg = VARIANTS[name]
    prefix = cfg["prefix"]
    small_vram = (
        torch.cuda.is_available()
        and torch.cuda.get_device_properties(0).total_memory < 20 * 1024**3
    )
    sft_batch = cfg["sft_batch_16gb"] if small_vram else cfg["sft_batch"]
    sft_accum = cfg["sft_accum_16gb"] if small_vram else cfg["sft_accum"]
    dpo_batch = cfg["dpo_batch_16gb"] if small_vram else cfg["dpo_batch"]
    dpo_accum = cfg["dpo_accum_16gb"] if small_vram else cfg["dpo_accum"]
    mine_batch = cfg["mine_batch_16gb"] if small_vram else cfg["mine_batch"]

    data_v11 = WORK / "scripts" / "train" / "data" / "v11"
    data_dir = data_v11 if (data_v11 / "train.jsonl").is_file() else WORK / "scripts" / "train" / "data" / "full"
    ckpt_sft = WORK / "checkpoints" / f"mend-v1-{name}-sft"
    ckpt_dpo = WORK / "checkpoints" / f"mend-v1-{name}-dpo"
    mined_jsonl = WORK / "checkpoints" / f"mend-v1-{name}-mined.jsonl"
    export_dir = WORK / "export" / f"mend-v1-{name}-int8"
    zip_out = Path(f"/content/mend-v1-{name}-int8.zip")
    eval_out = Path(f"/content/eval-mend-v1-{name}.json")
    t0 = time.monotonic()

    print(
        f"\n==================== MEND V1 ({name.upper()}) | small_vram={small_vram} ====================",
        flush=True,
    )

    # Stage 1: SFT + Encoder Edit Gate
    run(
        [
            sys.executable,
            "scripts/train/colab/01_train_sft.py",
            "--base-model",
            cfg["base_model"],
            "--train-jsonl",
            str(data_dir / "train.jsonl"),
            "--val-jsonl",
            str(data_dir / "val.jsonl"),
            "--output-dir",
            str(ckpt_sft),
            "--prefix",
            prefix,
            "--epochs",
            str(cfg["sft_epochs"]),
            "--lr",
            str(cfg["sft_lr"]),
            "--batch-size",
            str(sft_batch),
            "--grad-accum",
            str(sft_accum),
            "--gate-loss-weight",
            "0.5",
            "--max-length",
            "128",
            "--log-every",
            "100",
        ],
        cwd=WORK,
    )

    # Stage 2: Active Hard-Negative Mining + DPO Alignment
    run(
        [
            sys.executable,
            "scripts/train/colab/02_mine_and_dpo.py",
            "--sft-dir",
            str(ckpt_sft),
            "--mine-clean-jsonl",
            str(data_dir / "unseen_mine_clean.jsonl"),
            "--mine-error-jsonl",
            str(data_dir / "unseen_mine_errors.jsonl"),
            "--mined-out",
            str(mined_jsonl),
            "--output-dir",
            str(ckpt_dpo),
            "--prefix",
            prefix,
            "--mine-batch-size",
            str(mine_batch),
            "--batch-size",
            str(dpo_batch),
            "--grad-accum",
            str(dpo_accum),
            "--lr",
            str(cfg["dpo_lr"]),
            "--beta",
            "0.1",
            "--sft-weight",
            "0.1",
            "--gate-loss-weight",
            "0.5",
            "--epochs",
            "1",
            "--log-every",
            "50",
        ],
        cwd=WORK,
    )

    # Stage 3: INT8 KV-Cached ONNX Export + Gate Calibration + Verification
    run(
        [
            sys.executable,
            "scripts/train/colab/03_export_onnx.py",
            "--model-dir",
            str(ckpt_dpo),
            "--out-dir",
            str(export_dir),
            "--val-jsonl",
            str(data_dir / "val.jsonl"),
            "--prefix",
            prefix,
            "--zip-out",
            str(zip_out),
        ],
        cwd=WORK,
    )

    # Stage 4: Direct ONNX Multi-Suite Eval
    run(
        [
            sys.executable,
            "scripts/train/eval_model.py",
            "--onnx-dir",
            str(export_dir),
            "--jsonl-suite",
            f"jfleg={data_dir / 'eval_jfleg.jsonl'}",
            "--jsonl-suite",
            f"coedit_gec={data_dir / 'eval_coedit_gec.jsonl'}",
            "--jsonl-suite",
            f"casual_clean={data_dir / 'eval_casual_clean.jsonl'}",
            "--show-failures",
            "12",
            "--json-out",
            str(eval_out),
        ],
        cwd=WORK,
    )

    # Also copy the SFT-only ONNX eval? No, keep disk fast; print summary.
    dt = (time.monotonic() - t0) / 60.0
    print(
        f"\n[DONE {name}] finished in {dt:.1f} min | zip={zip_out} ({zip_out.stat().st_size / 1e6:.1f} MB) | eval={eval_out}",
        flush=True,
    )


def main() -> None:
    setup_env()
    if VARIANT == "both":
        run_variant("base")
        run_variant("small")
    elif VARIANT in VARIANTS:
        run_variant(VARIANT)
    else:
        raise ValueError(f"Unknown MEND_VARIANT={VARIANT!r}")


if __name__ == "__main__":
    main()
