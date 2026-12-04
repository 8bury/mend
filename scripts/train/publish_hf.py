#!/usr/bin/env python3
"""Publish mend-v1-small and mend-v1-base ONNX INT8 models to Hugging Face."""

from __future__ import annotations

import argparse
import json
from pathlib import Path

from huggingface_hub import HfApi

UPLOAD_FILES = [
    "encoder_model.onnx",
    "decoder_model.onnx",
    "decoder_with_past_model.onnx",
    "tokenizer.json",
    "mend_config.json",
]

MODEL_SPECS = {
    "small": {
        "local_dir": Path("scripts/train/artifacts/mend-v1-small-int8"),
        "repo_suffix": "mend-v1-small-onnx-int8",
        "title": "Mend v1 Small (ONNX INT8)",
        "base_model": "Unbabel/gec-t5_small",
        "params": "60M",
        "size_mb": "145 MB",
        "speed_note": "~112 ms avg on ThinkPad T480 CPU (63 ms on skipped clean sentences)",
        "standalone_caught": "71.4%",
        "standalone_exact": "58.2%",
        "standalone_fp": "5.4%",
        "pipeline_note": "Fast, lightweight grammar model for Mend with KV-cached decoding and an encoder early-exit gate.",
    },
    "base": {
        "local_dir": Path("scripts/train/artifacts/mend-v1-base-int8"),
        "repo_suffix": "mend-v1-base-onnx-int8",
        "title": "Mend v1 Base (ONNX INT8)",
        "base_model": "jbochi/coedit-base",
        "params": "250M",
        "size_mb": "409 MB",
        "speed_note": "~155 to 245 ms avg on ThinkPad T480 CPU (~40 ms on skipped clean sentences; ~60 to 100 ms on Apple Silicon)",
        "standalone_caught": "80.2%",
        "standalone_exact": "64.8%",
        "standalone_fp": "9.5% (4.1% in Relaxed mode)",
        "pipeline_note": "Full Mend pipeline (Mend v1 Base + Harper + Brazilian rules + DistilBERT homophones): 95.6% mistakes caught, 85.7% exact right fix, 4.1% false alarms on clean text (165-case benchmark).",
    },
}


def build_readme(repo_id: str, spec: dict, config: dict) -> str:
    prefix = config.get("prefix", "")
    gate_threshold = config.get("gate_threshold", 0.5)
    return f"""---
license: apache-2.0
language:
- en
tags:
- grammar-correction
- gec
- onnx
- int8
- t5
- mend
base_model: {spec['base_model']}
pipeline_tag: text2text-generation
---

# {spec['title']}

Local INT8 ONNX grammar correction model fine-tuned for [Mend](https://github.com/8bury/mend) with KV-cached decoding and a built-in encoder early-exit gate (`needs_edit_logit`).

## Highlights

- **Base model:** `{spec['base_model']}` ({spec['params']} parameters, Apache-2.0)
- **Format:** Dynamic INT8 ONNX (`encoder_model.onnx`, `decoder_model.onnx`, `decoder_with_past_model.onnx`) + `tokenizer.json` + `mend_config.json`
- **Total download size:** {spec['size_mb']}
- **CPU latency:** {spec['speed_note']}
- **Early-exit gate:** Encoder outputs `needs_edit_logit` (`sigmoid(logit) < gate_threshold` skips decoding clean sentences immediately). Supports Relaxed, Balanced, and Careful sensitivity modes.
- **Training recipe:** SFT on ~110k curated casual/ESL/homophone/typo/clean pairs (46.2% clean identity examples including hard negatives) followed by hard-negative mining and DPO to minimize false alarms on casual writing.

## Benchmarks

- **Standalone model (165 Mend test cases):** {spec['standalone_caught']} caught, {spec['standalone_exact']} exact fix, {spec['standalone_fp']} false alarms on clean text
- **Pipeline notes:** {spec['pipeline_note']}

## Files

| File | Purpose |
| --- | --- |
| `encoder_model.onnx` | T5 encoder outputting `last_hidden_state` and `needs_edit_logit` |
| `decoder_model.onnx` | First-step T5 decoder outputting `logits` and initial `present.*` KV cache |
| `decoder_with_past_model.onnx` | Cached T5 decoder reusing `past_key_values.*` for fast token generation |
| `tokenizer.json` | Hugging Face fast tokenizer |
| `mend_config.json` | Runtime metadata (`prefix`: `{prefix}`, `gate_threshold`: `{gate_threshold}`, `use_kv_cache`: `true`) |

## Usage in Mend

Mend downloads and runs `{repo_id}` locally via `ort` (ONNX Runtime) with zero cloud calls.

## License

Apache-2.0.
"""


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--token-file", type=Path, required=True)
    parser.add_argument("--namespace", type=str, default=None)
    parser.add_argument("--only", choices=["small", "base", "all"], default="all")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()

    token = args.token_file.read_text(encoding="utf-8").strip()
    if not token:
        raise SystemExit("Token file is empty")

    api = HfApi(token=token)
    who = api.whoami()
    username = args.namespace or who["name"]
    print(f"Authenticated as: {who['name']} (publishing under: {username})")

    targets = ["small", "base"] if args.only == "all" else [args.only]
    published = {}

    for key in targets:
        spec = MODEL_SPECS[key]
        local_dir: Path = spec["local_dir"]
        if not local_dir.is_dir():
            raise SystemExit(f"Missing artifact directory: {local_dir}")
        for filename in UPLOAD_FILES:
            if not (local_dir / filename).is_file():
                raise SystemExit(f"Missing required file: {local_dir / filename}")

        config = json.loads((local_dir / "mend_config.json").read_text(encoding="utf-8"))
        repo_id = f"{username}/{spec['repo_suffix']}"
        readme_text = build_readme(repo_id, spec, config)
        readme_path = local_dir / "README.md"
        readme_path.write_text(readme_text, encoding="utf-8")

        if args.dry_run:
            print(f"[dry-run] Would create/upload {repo_id} from {local_dir}")
            published[key] = {
                "repo_id": repo_id,
                "url": f"https://huggingface.co/{repo_id}",
            }
            continue

        print(f"Creating repo (if needed): {repo_id}")
        api.create_repo(repo_id=repo_id, repo_type="model", exist_ok=True, private=False)

        for filename in UPLOAD_FILES + ["README.md"]:
            file_path = local_dir / filename
            size_mb = file_path.stat().st_size / (1024 * 1024)
            print(f"  Uploading {filename} ({size_mb:.1f} MB) -> {repo_id} ...")
            api.upload_file(
                path_or_fileobj=str(file_path),
                path_in_repo=filename,
                repo_id=repo_id,
                repo_type="model",
                commit_message=f"Upload {filename}",
            )

        published[key] = {
            "repo_id": repo_id,
            "url": f"https://huggingface.co/{repo_id}",
            "files": {
                name: f"https://huggingface.co/{repo_id}/resolve/main/{name}"
                for name in UPLOAD_FILES
            },
        }
        print(f"Published: https://huggingface.co/{repo_id}")

    print("\nSUMMARY_JSON=" + json.dumps(published))


if __name__ == "__main__":
    main()
