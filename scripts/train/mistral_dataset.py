"""Build a frontier-curated training and evaluation dataset for Mend v1 using the Mistral API.

Streams open Parquet datasets from Hugging Face (no giant downloads), runs three
batched async Mistral API passes with append-only JSONL caching and strict USD
budget enforcement, folds in Mend's programmatic homophone/grammar rules, and
exports clean, leakage-free train/val/eval/DPO-mining JSONL files.

Run with the local uv environment:

    MISTRAL_API_KEY="$(cat /path/to/key)" scripts/train/.venv/bin/python \
        scripts/train/mistral_dataset.py --preset smoke --out-dir scripts/train/data/smoke
"""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import os
import random
import re
import sys
import time
import tomllib
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any, Sequence

if TYPE_CHECKING:
    import httpx

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[1]
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import build_dataset as bd

MISTRAL_CHAT_URL = "https://api.mistral.ai/v1/chat/completions"

# Conservative per-million-token USD pricing used for live tracking and --max-usd guard.
MODEL_PRICING_USD_PER_M: dict[str, tuple[float, float]] = {
    "deepseek-v4-1-flash-1017": (0.20, 0.60),
    "mistral-small-2603": (0.15, 0.60),
    "mistral-small-latest": (0.15, 0.60),
    "mistral-large-2512": (0.70, 2.10),
    "mistral-large-4": (0.70, 2.10),
    "mistral-large-4-0": (0.70, 2.10),
    "mistral-large-latest": (0.70, 2.10),
    "mistral-medium-3.5": (1.50, 7.50),
    "mistral-medium-latest": (1.50, 7.50),
}

EM_DASH = "\u2014"
_SENT_SPLIT_RE = re.compile(r"(?<=[.!?])\s+(?=[A-Za-z0-9\"'`(])")
_WHITESPACE_RE = re.compile(r"\s+")
_BAD_TEXT_RE = re.compile(
    r"(&amp;|&gt;|&lt;|\[deleted\]|\[removed\]|```|\]\(|^\s*[-*>#]|https?://\S{40,})"
)
_COEDIT_PREFIX_RE = re.compile(
    r"^(?:Remove all grammatical errors from this text|Fix grammatical errors in this sentence|"
    r"Fix grammaticality in this sentence|Fix grammaticality|Fix grammar in this sentence|"
    r"Fix grammar|Make this text grammatical|Fix the grammar mistakes|"
    r"Correct the grammar of this sentence|Fix all grammatical errors|"
    r"Update to remove grammar errors|Improve the grammaticality of this text|"
    r"Grammar error correction|Fix disfluencies in the sentence)\s*:\s*",
    re.IGNORECASE,
)

PRESETS: dict[str, dict[str, int]] = {
    "smoke": {
        "casual_raw": 240,
        "gec_raw": 160,
        "synth_homophone": 60,
        "synth_esl_br": 60,
        "synth_grammar": 40,
        "targeted_batches": 4,
        "programmatic": 120,
        "eval_casual_clean": 40,
        "eval_jfleg": 100,
        "eval_coedit": 100,
        "mine_clean": 80,
        "mine_errors": 40,
        "val_max": 100,
    },
    "medium": {
        "casual_raw": 18000,
        "gec_raw": 12000,
        "synth_homophone": 4500,
        "synth_esl_br": 3500,
        "synth_grammar": 3000,
        "targeted_batches": 250,
        "programmatic": 8000,
        "eval_casual_clean": 500,
        "eval_jfleg": 748,
        "eval_coedit": 500,
        "mine_clean": 15000,
        "mine_errors": 4000,
        "val_max": 2500,
    },
    "full": {
        "casual_raw": 52000,
        "gec_raw": 28000,
        "synth_homophone": 9000,
        "synth_esl_br": 6000,
        "synth_grammar": 6000,
        "targeted_batches": 600,
        "programmatic": 14000,
        "eval_casual_clean": 1000,
        "eval_jfleg": 748,
        "eval_coedit": 500,
        "mine_clean": 28000,
        "mine_errors": 8000,
        "val_max": 4000,
    },
}


@dataclass
class CostTracker:
    max_usd: float
    prompt_tokens: int = 0
    completion_tokens: int = 0
    total_usd: float = 0.0
    requests: int = 0
    errors: int = 0
    by_model: dict[str, dict[str, float]] = field(default_factory=dict)

    def record(self, model: str, prompt_toks: int, completion_toks: int) -> float:
        in_rate, out_rate = MODEL_PRICING_USD_PER_M.get(model, (1.0, 3.0))
        cost = (prompt_toks * in_rate + completion_toks * out_rate) / 1_000_000.0
        self.prompt_tokens += prompt_toks
        self.completion_tokens += completion_toks
        self.total_usd += cost
        self.requests += 1
        bucket = self.by_model.setdefault(
            model, {"requests": 0.0, "prompt_tokens": 0.0, "completion_tokens": 0.0, "usd": 0.0}
        )
        bucket["requests"] += 1
        bucket["prompt_tokens"] += prompt_toks
        bucket["completion_tokens"] += completion_toks
        bucket["usd"] += cost
        return cost

    def check_budget(self) -> None:
        if self.total_usd >= self.max_usd:
            raise RuntimeError(
                f"Budget cap reached: ${self.total_usd:.4f} >= --max-usd ${self.max_usd:.2f}"
            )


def _hash_key(prefix: str, text: str) -> str:
    return hashlib.sha256(f"{prefix}\n{text}".encode("utf-8")).hexdigest()[:20]


def _clean_sentence_text(raw: str) -> str:
    text = _WHITESPACE_RE.sub(" ", raw.replace("\r", " ").replace("\n", " ")).strip()
    return text


def _is_good_raw_sentence(text: str, min_words: int = 5, max_words: int = 42) -> bool:
    if not text or EM_DASH in text:
        return False
    if _BAD_TEXT_RE.search(text):
        return False
    if len(text) < 20 or len(text) > 260:
        return False
    words = text.split()
    if not (min_words <= len(words) <= max_words):
        return False
    alpha = sum(1 for ch in text if ch.isalpha())
    if alpha < len(text) * 0.55:
        return False
    # Skip sentences with lots of non-ASCII characters (mostly non-English).
    non_ascii = sum(1 for ch in text if ord(ch) > 127)
    if non_ascii > 3:
        return False
    return True


def _extract_sentences(blob: str, max_per_doc: int = 3) -> list[str]:
    if not isinstance(blob, str) or not blob.strip():
        return []
    out: list[str] = []
    for line in blob.splitlines():
        line = line.strip()
        if not line or _BAD_TEXT_RE.search(line):
            continue
        for part in _SENT_SPLIT_RE.split(line):
            sent = _clean_sentence_text(part)
            if _is_good_raw_sentence(sent):
                out.append(sent)
                if len(out) >= max_per_doc:
                    return out
    return out


def load_blocked_eval_keys() -> set[str]:
    """Collect normalized inputs from Mend's TOML corpus and eval_cases.toml."""
    keys: set[str] = set()
    corpus_dir = REPO_ROOT / "crates" / "mend-core" / "tests" / "corpus"
    toml_paths = list(corpus_dir.glob("*.toml")) if corpus_dir.is_dir() else []
    extra = SCRIPT_DIR / "eval_cases.toml"
    if extra.is_file():
        toml_paths.append(extra)
    for path in toml_paths:
        try:
            with path.open("rb") as fh:
                doc = tomllib.load(fh)
        except Exception:
            continue
        for entry in doc.get("case", doc.get("cases", [])):
            if isinstance(entry, dict):
                for field_name in ("input", "expected"):
                    val = entry.get(field_name)
                    if isinstance(val, str) and val.strip():
                        keys.add(bd._normalized(val))
    return keys


def stream_casual_pool(
    target_count: int,
    words: bd.WordLists,
    blocked: set[str],
    seed: int = 42,
) -> list[str]:
    """Stream diverse real casual English from Reddit, TLDR-17, OASST2, and FineWeb-Edu."""
    from datasets import load_dataset

    rng = random.Random(seed)
    seen: set[str] = set(blocked)
    collected: list[str] = []

    quotas = [
        ("reddit", int(target_count * 0.45)),
        ("tldr17", int(target_count * 0.25)),
        ("oasst2", int(target_count * 0.12)),
        ("fineweb", target_count),
    ]

    def try_add(sent: str) -> bool:
        key = bd._normalized(sent)
        if not key or key in seen:
            return False
        seen.add(key)
        collected.append(sent)
        return True

    # 1. Reddit title + body (real casual/dev English).
    q_reddit = quotas[0][1]
    print(f"[stream] reddit-title-body (target {q_reddit})...", flush=True)
    added = 0
    try:
        ds = load_dataset("sentence-transformers/reddit-title-body", split="train", streaming=True)
        for row in ds:
            if added >= q_reddit:
                break
            for field_name in ("title", "body"):
                for sent in _extract_sentences(row.get(field_name, ""), max_per_doc=2):
                    if try_add(sent):
                        added += 1
                        if added >= q_reddit:
                            break
                if added >= q_reddit:
                    break
    except Exception as exc:
        print(f"[warn] reddit stream stopped early ({added} rows): {exc}", flush=True)

    # 2. webis/tldr-17 (casual long-tail Reddit prose).
    q_tldr = quotas[1][1]
    print(f"[stream] webis/tldr-17 (target {q_tldr})...", flush=True)
    added = 0
    try:
        ds = load_dataset(
            "webis/tldr-17", split="train", revision="refs/convert/parquet", streaming=True
        )
        for row in ds:
            if added >= q_tldr:
                break
            for sent in _extract_sentences(row.get("normalizedBody", ""), max_per_doc=2):
                if try_add(sent):
                    added += 1
                    if added >= q_tldr:
                        break
    except Exception as exc:
        print(f"[warn] tldr-17 stream stopped early ({added} rows): {exc}", flush=True)

    # 3. OpenAssistant/oasst2 (conversational English human prompts).
    q_oasst = quotas[2][1]
    print(f"[stream] OpenAssistant/oasst2 (target {q_oasst})...", flush=True)
    added = 0
    try:
        ds = load_dataset("OpenAssistant/oasst2", split="train", streaming=True)
        for row in ds:
            if added >= q_oasst:
                break
            if row.get("lang") != "en" or row.get("role") != "prompter":
                continue
            for sent in _extract_sentences(row.get("text", ""), max_per_doc=2):
                if try_add(sent):
                    added += 1
                    if added >= q_oasst:
                        break
    except Exception as exc:
        print(f"[warn] oasst2 stream stopped early ({added} rows): {exc}", flush=True)

    # 4. FineWeb-Edu (clean general prose rich in homophones).
    remaining = max(0, target_count - len(collected))
    if remaining > 0:
        print(f"[stream] HuggingFaceFW/fineweb-edu (target {remaining})...", flush=True)
        added = 0
        try:
            ds = load_dataset("HuggingFaceFW/fineweb-edu", "sample-10BT", split="train", streaming=True)
            for row in ds:
                if added >= remaining:
                    break
                for sent in _extract_sentences(row.get("text", ""), max_per_doc=2):
                    # Prioritize confusion-bearing sentences so homophone coverage is dense.
                    if added < remaining // 2 and not bd.has_confusion_word(sent, words):
                        continue
                    if try_add(sent):
                        added += 1
                        if added >= remaining:
                            break
        except Exception as exc:
            print(f"[warn] fineweb-edu stream stopped early ({added} rows): {exc}", flush=True)

    rng.shuffle(collected)
    print(f"[stream] total raw casual/general pool: {len(collected)}", flush=True)
    return collected


def _strip_coedit_prefix(src: str) -> str:
    cleaned = _COEDIT_PREFIX_RE.sub("", src.strip(), count=1).strip()
    if cleaned == src.strip() and ": " in src[:65]:
        cleaned = src.split(": ", 1)[1].strip()
    return _clean_sentence_text(cleaned)


def stream_gec_replay_pool(
    target_count: int,
    words: bd.WordLists,
    blocked: set[str],
    seed: int = 42,
) -> list[dict[str, str]]:
    """Stream general GEC pairs from grammarly/coedit and liweili/c4_200m."""
    from datasets import load_dataset

    rng = random.Random(seed + 1)
    seen: set[str] = set(blocked)
    pairs: list[dict[str, str]] = []

    def try_add(src: str, tgt: str, origin: str) -> bool:
        src = _clean_sentence_text(src)
        tgt = _clean_sentence_text(tgt)
        if not src or not tgt or src == tgt:
            return False
        if not _is_good_raw_sentence(src, min_words=4, max_words=50):
            return False
        if not bd.verify_pair(src, tgt, words, max_changed_words=4):
            return False
        key = bd._normalized(src)
        if not key or key in seen:
            return False
        seen.add(key)
        pairs.append({"input": src, "target": tgt, "origin": origin})
        return True

    q_coedit = int(target_count * 0.55)
    print(f"[stream] grammarly/coedit gec (target {q_coedit})...", flush=True)
    added = 0
    try:
        ds = load_dataset("grammarly/coedit", split="train", streaming=True)
        for row in ds:
            if added >= q_coedit:
                break
            if row.get("task") != "gec":
                continue
            src = _strip_coedit_prefix(row.get("src", ""))
            tgt = row.get("tgt", "")
            if try_add(src, tgt, "coedit"):
                added += 1
    except Exception as exc:
        print(f"[warn] coedit stream stopped early ({added}): {exc}", flush=True)

    q_c4 = max(0, target_count - len(pairs))
    if q_c4 > 0:
        print(f"[stream] liweili/c4_200m (target {q_c4})...", flush=True)
        added = 0
        try:
            ds = load_dataset(
                "liweili/c4_200m", split="train", revision="refs/convert/parquet", streaming=True
            )
            for row in ds:
                if added >= q_c4:
                    break
                if try_add(row.get("input", ""), row.get("output", ""), "c4_200m"):
                    added += 1
        except Exception as exc:
            print(f"[warn] c4_200m stream stopped early ({added}): {exc}", flush=True)

    rng.shuffle(pairs)
    print(f"[stream] total pre-filtered GEC replay pool: {len(pairs)}", flush=True)
    return pairs


def build_heldout_public_evals(
    jfleg_limit: int,
    coedit_limit: int,
) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    """Build held-out JFLEG and CoEdIT-GEC validation suites (never used in training)."""
    from datasets import load_dataset

    jfleg_rows: list[dict[str, Any]] = []
    try:
        ds = load_dataset("jhu-clsp/jfleg", split="test", streaming=True)
        for row in ds:
            if len(jfleg_rows) >= jfleg_limit:
                break
            sent = _clean_sentence_text(row.get("sentence", ""))
            refs = [_clean_sentence_text(r) for r in (row.get("corrections") or []) if r and r.strip()]
            if not sent or not refs or EM_DASH in sent:
                continue
            # Clean JFLEG Penn-Treebank spacing around punctuation slightly only if needed;
            # keep original raw tokens intact so scores stay comparable to literature.
            jfleg_rows.append(
                {
                    "input": sent,
                    "target": refs[0],
                    "references": refs,
                    "source": "jfleg_test",
                    "is_clean": sent == refs[0],
                }
            )
    except Exception as exc:
        print(f"[warn] jfleg load failed: {exc}", flush=True)

    coedit_rows: list[dict[str, Any]] = []
    try:
        ds = load_dataset("grammarly/coedit", split="validation", streaming=True)
        for row in ds:
            if len(coedit_rows) >= coedit_limit:
                break
            if row.get("task") != "gec":
                continue
            src = _strip_coedit_prefix(row.get("src", ""))
            tgt = _clean_sentence_text(row.get("tgt", ""))
            if not src or not tgt or EM_DASH in src or EM_DASH in tgt:
                continue
            coedit_rows.append(
                {
                    "input": src,
                    "target": tgt,
                    "source": "coedit_val_gec",
                    "is_clean": src == tgt,
                }
            )
    except Exception as exc:
        print(f"[warn] coedit validation load failed: {exc}", flush=True)

    print(
        f"[eval] held-out public benchmarks: jfleg={len(jfleg_rows)}, coedit_val={len(coedit_rows)}",
        flush=True,
    )
    return jfleg_rows, coedit_rows


# ---------------------------------------------------------------------------
# Mistral API Async Client with Retry & Append-Only Cache
# ---------------------------------------------------------------------------


def _load_cache(path: Path) -> dict[str, dict[str, Any]]:
    cache: dict[str, dict[str, Any]] = {}
    if not path.is_file():
        return cache
    with path.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            try:
                obj = json.loads(line)
                key = obj.get("key")
                if isinstance(key, str):
                    cache[key] = obj
            except json.JSONDecodeError:
                continue
    return cache


def _append_cache(path: Path, rows: Sequence[dict[str, Any]]) -> None:
    if not rows:
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a", encoding="utf-8") as fh:
        for row in rows:
            fh.write(json.dumps(row, ensure_ascii=False) + "\n")


async def call_mistral_json(
    client: httpx.AsyncClient,
    api_key: str,
    model: str,
    system_prompt: str,
    user_payload: str,
    tracker: CostTracker,
    semaphore: asyncio.Semaphore,
    temperature: float = 0.2,
    max_tokens: int = 2400,
) -> dict[str, Any] | None:
    import httpx

    tracker.check_budget()
    headers = {
        "Authorization": f"Bearer {api_key}",
        "Content-Type": "application/json",
    }
    body = {
        "model": model,
        "temperature": temperature,
        "max_tokens": max_tokens,
        "response_format": {"type": "json_object"},
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": user_payload},
        ],
    }
    async with semaphore:
        for attempt in range(6):
            tracker.check_budget()
            try:
                resp = await client.post(MISTRAL_CHAT_URL, headers=headers, json=body, timeout=90.0)
                if resp.status_code == 200:
                    data = resp.json()
                    usage = data.get("usage") or {}
                    tracker.record(
                        model,
                        int(usage.get("prompt_tokens", 0)),
                        int(usage.get("completion_tokens", 0)),
                    )
                    content = data["choices"][0]["message"]["content"]
                    if isinstance(content, list):
                        text_parts = [
                            p.get("text", "")
                            for p in content
                            if isinstance(p, dict) and p.get("type") == "text"
                        ]
                        content = "".join(text_parts)
                    return json.loads(content)
                if resp.status_code in (429, 500, 502, 503, 504):
                    wait = min(30.0, (2.0**attempt) + random.uniform(0.2, 1.0))
                    await asyncio.sleep(wait)
                    continue
                tracker.errors += 1
                print(
                    f"[err] Mistral HTTP {resp.status_code} ({model}): {resp.text[:160]}",
                    flush=True,
                )
                return None
            except (httpx.HTTPError, json.JSONDecodeError, KeyError, IndexError) as exc:
                if attempt < 4:
                    await asyncio.sleep(min(20.0, (1.8**attempt) + random.uniform(0.1, 0.8)))
                    continue
                tracker.errors += 1
                print(f"[err] Mistral call failed ({model}): {type(exc).__name__}: {exc}", flush=True)
                return None
    tracker.errors += 1
    return None


# ---------------------------------------------------------------------------
# Prompts (strictly no em dashes!)
# ---------------------------------------------------------------------------

PASS_A_SYSTEM = """You are a strict, casual-friendly English proofreader building gold training data for Mend, a local grammar checker.
You receive a JSON list of sentences: {"items": [{"id": 0, "text": "..."}, ...]}.
For EACH item, decide one of three statuses:
- "clean": The sentence is understandable natural English with NO real spelling mistakes, NO wrong homophones/real-word typos, and NO clear grammar errors.
  IMPORTANT: Do NOT flag casual style! Lowercase "i", missing sentence-start capitalization, missing trailing period, missing commas, missing hyphens ("good looking"), missing quotation marks, uncontracted or contracted forms ("there is" vs "there's"), casual slang ("gonna", "wanna", "tbh", "imo", "ngl", "lol", "kinda"), tech terms, filenames, code identifiers, URLs, and natural conversational fragments are ALL CLEAN.
- "fixed": The sentence has a genuine spelling mistake, wrong homophone or real-word typo (like "died my hair" -> "dyed my hair", "loose" -> "lose", "form" -> "from", "defiantly" -> "definitely"), or clear grammar/ESL error.
  Provide "fixed" with the SMALLEST possible edit (1 to 3 words changed). Preserve the exact original casing, slang, contractions, hyphens, and punctuation everywhere else. Never rewrite style. Never use em dashes.
- "drop": The text is gibberish, mostly non-English, broken markup, spam, or needs a heavy rewrite (>3 words) to make sense.

Return ONLY valid JSON:
{"items": [{"id": 0, "status": "clean", "fixed": ""}, {"id": 1, "status": "fixed", "fixed": "corrected sentence here"}, ...]}"""

PASS_B_SYSTEM = """You are a strict quality judge filtering grammar correction pairs for Mend, a casual-friendly local grammar checker.
You receive JSON: {"items": [{"id": 0, "input": "...", "target": "..."}, ...]}.
For EACH pair, return "keep" ONLY if ALL of these hold:
1. "input" contains a genuine grammatical, spelling, word-choice, or punctuation mistake.
2. "target" fixes that mistake accurately with minimal edits (no unnecessary paraphrasing, no meaning change, no pedantic formalization).
3. Neither side is gibberish, truncated, or contains em dashes.
Otherwise return "drop".

Return ONLY valid JSON:
{"items": [{"id": 0, "verdict": "keep"}, {"id": 1, "verdict": "drop"}, ...]}"""

PASS_C_PROMPTS: dict[str, str] = {
    "homophone": """You are creating realistic training data for a local English grammar checker (Mend).
You receive clean sentences: {"items": [{"id": 0, "text": "..."}, ...]}.
For EACH sentence, inject EXACTLY ONE realistic homophone or real-word typo mistake into the sentence while keeping every other word, casing, slang, and punctuation IDENTICAL.
Examples of great mistakes:
- Homophones: died/dyed, loose/lose, affect/effect, then/than, their/there/they're, weather/whether, principal/principle, complement/compliment, break/brake, quiet/quite, breath/breathe, dessert/desert, peak/peek/pique, passed/past, lead/led, wear/where, to/too/two, its/it's, your/you're, hear/here, buy/by, bare/bear, piece/peace, waist/waste, sight/site, board/bored, allowed/aloud, role/roll, stationary/stationery, cue/queue.
- Real-word typos: form/from, defiantly/definitely, manger/manager, pubic/public, trail/trial, angel/angle, dairy/diary, causal/casual, collage/college, trough/through, thought/though, wander/wonder, statue/statute, personal/personnel.
If a sentence already contains a good target word, corrupt that word; otherwise subtly swap one natural word for a confused real word that makes the sentence clearly wrong in context.
If no natural single-word homophone/real-word error fits cleanly, return "broken": "" to skip it.
Never change casing or punctuation. Never use em dashes.
Return ONLY valid JSON: {"items": [{"id": 0, "broken": "..."}, ...]}""",
    "esl_br": """You are creating realistic training data for a local English grammar checker (Mend) that helps Brazilian Portuguese and general ESL speakers writing everyday casual or work English.
You receive clean sentences: {"items": [{"id": 0, "text": "..."}, ...]}.
For EACH sentence, check if ONE of these genuine Brazilian Portuguese or ESL L1-interference mistakes fits NATURALLY and UNAMBIGUOUSLY without changing the meaning (1 to 3 words changed max, keeping all other words, contractions, casing, slang, and punctuation IDENTICAL):
- Calque prepositions/verbs: depend on -> depend of, married to -> married with, on the weekend -> in the weekend, focus on -> focus in, think of/about -> think in, explain to me -> explain me, discuss the -> discuss about the, go home -> go to home, ask a question -> make a question, make a decision -> take a decision, wait for -> wait, listen to -> listen.
- False cognates (ONLY when the original word truly means the cognate target): intend/plan -> pretend, currently -> actually, relatives -> parents, attend -> assist, summarize -> resume, bookstore -> library, factory -> fabric, sensitive -> sensible, tolerate/stand -> support. (Do NOT swap "help" to "support" or "Mac like" to "Mac sensible"!)
- Dropped dummy subject "it": "it is raining" -> "is raining", "it's hard to" -> "is hard to", "it was really" -> "was really".
- "have" for existence: "there are many" -> "have many", "there is a problem" -> "have a problem".
- Uncountable plurals: information -> informations, advice -> advices, feedback -> feedbacks, software -> softwares, equipment -> equipments, homework -> homeworks.
- Duration/tense/article ESL slips: "for 3 years" -> "since 3 years", "am 25 years old" -> "have 25 years", wrong past tense after yesterday/last week, missing "a"/"an"/"the" before singular noun.
CRITICAL RULE: The corrupted sentence MUST be unambiguously wrong English, and the original sentence MUST be the obvious minimal fix. If no pattern fits cleanly and naturally, return "broken": "" to skip it! Skipping 40-60% of sentences is EXPECTED and GOOD.
Never change unrelated words, contractions, casing, or punctuation. Never use em dashes.
Return ONLY valid JSON: {"items": [{"id": 0, "broken": "..."}, ...]}""",
    "grammar": """You are creating realistic training data for a local English grammar checker (Mend).
You receive clean sentences: {"items": [{"id": 0, "text": "..."}, ...]}.
For EACH sentence, inject EXACTLY ONE subtle, unambiguous everyday English grammar mistake while keeping EVERY OTHER word, contraction ("there is" vs "there's"), casing, slang, and punctuation IDENTICAL (1 to 2 words changed max).
Mix across:
- Subject-verb agreement (he doesn't -> he don't, they were -> they was, people are -> people is, everyone has -> everyone have)
- Wrong verb form after modal/to (to go -> to went, can go -> can goes, should have -> should of, could have -> could of)
- Missing or wrong article (a user -> an user, an hour -> a hour, an apple -> a apple, missing a/an/the before singular countable noun)
- Wrong tense with clear time marker (yesterday i went -> yesterday i go, last week she bought -> last week she buy)
- Wrong preposition or missing function word (good at -> good in, interested in -> interested on, went to the -> went the, look forward to seeing -> look forward to see)
- Wrong comparative (better -> more better, fastest -> most fastest)
Keep EVERY untouched word identical (never expand or contract unrelated words). If no clean mistake fits, return "broken": "".
Never use em dashes.
Return ONLY valid JSON: {"items": [{"id": 0, "broken": "..."}, ...]}""",
}


async def run_pass_a(
    sentences: list[str],
    cache_path: Path,
    client: httpx.AsyncClient,
    api_key: str,
    model: str,
    tracker: CostTracker,
    concurrency: int,
    batch_size: int = 20,
) -> dict[str, dict[str, Any]]:
    cache = _load_cache(cache_path)
    todo: list[tuple[str, str]] = []
    for sent in sentences:
        key = _hash_key("pass_a", sent)
        if key not in cache:
            todo.append((key, sent))

    print(
        f"[pass_a] model={model} total={len(sentences)} cached={len(sentences) - len(todo)} todo={len(todo)}",
        flush=True,
    )
    if not todo:
        return cache

    sem = asyncio.Semaphore(concurrency)
    batches = [todo[i : i + batch_size] for i in range(0, len(todo), batch_size)]
    done_batches = 0
    t0 = time.monotonic()

    async def process_batch(batch: list[tuple[str, str]]) -> None:
        nonlocal done_batches
        payload = json.dumps(
            {"items": [{"id": idx, "text": text} for idx, (_, text) in enumerate(batch)]},
            ensure_ascii=False,
        )
        res = await call_mistral_json(
            client, api_key, model, PASS_A_SYSTEM, payload, tracker, sem, temperature=0.1, max_tokens=2600
        )
        if not res or not isinstance(res.get("items"), list):
            return
        by_id: dict[int, dict[str, Any]] = {}
        for item in res["items"]:
            if isinstance(item, dict) and isinstance(item.get("id"), int):
                by_id[item["id"]] = item
        to_save: list[dict[str, Any]] = []
        for idx, (key, text) in enumerate(batch):
            item = by_id.get(idx)
            if not item:
                continue
            status = str(item.get("status", "drop")).lower().strip()
            fixed = _clean_sentence_text(str(item.get("fixed", "")))
            if status not in ("clean", "fixed", "drop"):
                status = "drop"
            record = {"key": key, "text": text, "status": status, "fixed": fixed}
            cache[key] = record
            to_save.append(record)
        _append_cache(cache_path, to_save)
        done_batches += 1
        if done_batches % 20 == 0 or done_batches == len(batches):
            elapsed = time.monotonic() - t0
            print(
                f"  [pass_a] {done_batches}/{len(batches)} batches | "
                f"{elapsed:.1f}s | est ${tracker.total_usd:.3f} | errs={tracker.errors}",
                flush=True,
            )

    await asyncio.gather(*(process_batch(b) for b in batches))
    return cache


async def run_pass_b(
    pairs: list[dict[str, str]],
    cache_path: Path,
    client: httpx.AsyncClient,
    api_key: str,
    model: str,
    tracker: CostTracker,
    concurrency: int,
    batch_size: int = 20,
) -> dict[str, dict[str, Any]]:
    cache = _load_cache(cache_path)
    todo: list[tuple[str, dict[str, str]]] = []
    for pair in pairs:
        key = _hash_key("pass_b", f"{pair['input']}\t{pair['target']}")
        if key not in cache:
            todo.append((key, pair))

    print(
        f"[pass_b] model={model} total={len(pairs)} cached={len(pairs) - len(todo)} todo={len(todo)}",
        flush=True,
    )
    if not todo:
        return cache

    sem = asyncio.Semaphore(concurrency)
    batches = [todo[i : i + batch_size] for i in range(0, len(todo), batch_size)]
    done_batches = 0
    t0 = time.monotonic()

    async def process_batch(batch: list[tuple[str, dict[str, str]]]) -> None:
        nonlocal done_batches
        payload = json.dumps(
            {
                "items": [
                    {"id": idx, "input": p["input"], "target": p["target"]}
                    for idx, (_, p) in enumerate(batch)
                ]
            },
            ensure_ascii=False,
        )
        res = await call_mistral_json(
            client, api_key, model, PASS_B_SYSTEM, payload, tracker, sem, temperature=0.0, max_tokens=1200
        )
        if not res or not isinstance(res.get("items"), list):
            return
        by_id: dict[int, dict[str, Any]] = {}
        for item in res["items"]:
            if isinstance(item, dict) and isinstance(item.get("id"), int):
                by_id[item["id"]] = item
        to_save: list[dict[str, Any]] = []
        for idx, (key, pair) in enumerate(batch):
            item = by_id.get(idx)
            if not item:
                continue
            verdict = str(item.get("verdict", "drop")).lower().strip()
            record = {
                "key": key,
                "input": pair["input"],
                "target": pair["target"],
                "origin": pair["origin"],
                "verdict": "keep" if verdict == "keep" else "drop",
            }
            cache[key] = record
            to_save.append(record)
        _append_cache(cache_path, to_save)
        done_batches += 1
        if done_batches % 20 == 0 or done_batches == len(batches):
            elapsed = time.monotonic() - t0
            print(
                f"  [pass_b] {done_batches}/{len(batches)} batches | "
                f"{elapsed:.1f}s | est ${tracker.total_usd:.3f} | errs={tracker.errors}",
                flush=True,
            )

    await asyncio.gather(*(process_batch(b) for b in batches))
    return cache


async def run_pass_c_category(
    category: str,
    clean_sentences: list[str],
    cache_path: Path,
    client: httpx.AsyncClient,
    api_key: str,
    model: str,
    tracker: CostTracker,
    concurrency: int,
    batch_size: int = 15,
) -> dict[str, dict[str, Any]]:
    cache = _load_cache(cache_path)
    todo: list[tuple[str, str]] = []
    for sent in clean_sentences:
        key = _hash_key(f"pass_c_{category}", sent)
        if key not in cache:
            todo.append((key, sent))

    print(
        f"[pass_c:{category}] model={model} total={len(clean_sentences)} "
        f"cached={len(clean_sentences) - len(todo)} todo={len(todo)}",
        flush=True,
    )
    if not todo:
        return cache

    sem = asyncio.Semaphore(concurrency)
    system_prompt = PASS_C_PROMPTS[category]
    batches = [todo[i : i + batch_size] for i in range(0, len(todo), batch_size)]
    done_batches = 0
    t0 = time.monotonic()

    async def process_batch(batch: list[tuple[str, str]]) -> None:
        nonlocal done_batches
        payload = json.dumps(
            {"items": [{"id": idx, "text": text} for idx, (_, text) in enumerate(batch)]},
            ensure_ascii=False,
        )
        res = await call_mistral_json(
            client, api_key, model, system_prompt, payload, tracker, sem, temperature=0.5, max_tokens=2600
        )
        if not res or not isinstance(res.get("items"), list):
            return
        by_id: dict[int, dict[str, Any]] = {}
        for item in res["items"]:
            if isinstance(item, dict) and isinstance(item.get("id"), int):
                by_id[item["id"]] = item
        to_save: list[dict[str, Any]] = []
        for idx, (key, clean) in enumerate(batch):
            item = by_id.get(idx)
            if not item:
                continue
            broken = _clean_sentence_text(str(item.get("broken", "")))
            record = {"key": key, "category": category, "broken": broken, "clean": clean}
            cache[key] = record
            to_save.append(record)
        _append_cache(cache_path, to_save)
        done_batches += 1
        if done_batches % 20 == 0 or done_batches == len(batches):
            elapsed = time.monotonic() - t0
            print(
                f"  [pass_c:{category}] {done_batches}/{len(batches)} batches | "
                f"{elapsed:.1f}s | est ${tracker.total_usd:.3f} | errs={tracker.errors}",
                flush=True,
            )

    await asyncio.gather(*(process_batch(b) for b in batches))
    return cache


TARGETED_PATTERNS: tuple[tuple[str, str], ...] = (
    ("homophone_hard", "died vs dyed (e.g. dyed my hair / dyed the shirt vs died)"),
    ("homophone_hard", "loose vs lose (e.g. lose my keys / lose weight vs loose bolts)"),
    ("homophone_hard", "affect vs effect (verb affect vs noun effect)"),
    ("homophone_hard", "then vs than (comparisons with than vs sequence with then)"),
    ("homophone_hard", "there vs their vs they're in casual messages"),
    ("homophone_hard", "to vs too vs two in everyday typing"),
    ("homophone_hard", "its vs it's and your vs you're in casual chat"),
    ("homophone_hard", "weather vs whether in everyday questions"),
    ("homophone_hard", "principal vs principle and complement vs compliment"),
    ("homophone_hard", "break vs brake and quiet vs quite"),
    ("homophone_hard", "breath vs breathe and dessert vs desert"),
    ("homophone_hard", "passed vs past and lead vs led"),
    ("homophone_hard", "peak vs peek vs pique and cue vs queue"),
    ("homophone_hard", "wear vs where and hear vs here and buy vs by"),
    ("homophone_hard", "piece vs peace, waist vs waste, sight vs site, board vs bored"),
    ("homophone_hard", "stationary vs stationery, allowed vs aloud, bare vs bear, role vs roll"),
    ("real_word_typo", "form vs from, defiantly vs definitely, manger vs manager"),
    ("real_word_typo", "pubic vs public, trail vs trial, angel vs angle, causal vs casual"),
    ("real_word_typo", "collage vs college, trough vs through, wander vs wonder, dairy vs diary"),
    ("real_word_typo", "personal vs personnel, statue vs statute, lighting vs lightning, moral vs morale"),
    ("esl_br_targeted", "false cognate: pretend used instead of intend or plan"),
    ("esl_br_targeted", "false cognate: actually used instead of currently or nowadays"),
    ("esl_br_targeted", "false cognate: parents used instead of relatives or extended family"),
    ("esl_br_targeted", "false cognate: assist used instead of attend (a class/meeting/event)"),
    ("esl_br_targeted", "false cognate: resume used instead of summarize or sum up"),
    ("esl_br_targeted", "false cognate: library used instead of bookstore, or fabric instead of factory"),
    ("esl_br_targeted", "false cognate: sensible used instead of sensitive, or push instead of pull"),
    ("esl_br_targeted", "PT-BR calque: have/has used instead of there is / there are"),
    ("esl_br_targeted", "PT-BR calque: dropped dummy subject it (is raining, is hard to, was really good)"),
    ("esl_br_targeted", "PT-BR calque: depend of -> depend on, married with -> married to, focus in -> focus on"),
    ("esl_br_targeted", "PT-BR calque: in the weekend -> on the weekend, think in -> think about/of"),
    ("esl_br_targeted", "PT-BR calque: explain me -> explain to me, discuss about -> discuss"),
    ("esl_br_targeted", "PT-BR calque: go to home / arrive in home -> go home / get home"),
    ("esl_br_targeted", "PT-BR calque: make a question -> ask a question, take a decision -> make a decision"),
    ("esl_br_targeted", "PT-BR calque: wait someone -> wait for someone, listen music -> listen to music"),
    ("esl_br_targeted", "PT-BR uncountable plurals: informations, advices, feedbacks, softwares, equipments, homeworks"),
    ("esl_br_targeted", "PT-BR age and duration: have 25 years -> am 25 years old, since 2 years -> for 2 years"),
    ("esl_br_targeted", "PT-BR verb/auxiliary slips: yesterday i go/see/buy, i am agree, i have sure"),
    ("casual_dev_clean", "clean casual tech/dev chat with filenames (README.md, cargo.toml), ms timings (900ms), snake_case, URLs, slang (gonna, tbh, ngl, imo), and lowercase i"),
    ("casual_dev_clean", "clean everyday Slack/Discord messages with contractions, abbreviations (fyi, lgtm, pr, api, cli, gpu), and natural sentence fragments"),
)

TARGETED_TOPICS: tuple[str, ...] = (
    "software engineering and debugging",
    "remote work and Slack standups",
    "daily errands, cooking, and groceries",
    "music, concerts, and movies",
    "gaming and Discord chat",
    "travel, flights, and hotels",
    "fitness, running, and gym routines",
    "college classes, studying, and exams",
    "startups, product launches, and roadmaps",
    "coffee shops, restaurants, and weekend plans",
    "pets, family, and roommates",
    "cars, commuting, and weather",
    "personal finance, rent, and shopping",
    "hardware, Linux setups, and keyboards",
    "books, podcasts, and side projects",
)

PASS_D_SYSTEM = """You are generating diverse, ultra-realistic everyday English training examples for Mend, a local casual-friendly grammar checker.
Given a pattern and topic, produce TWO separate JSON lists:
1. "errors": 16 unique error pairs [{"broken": "...", "clean": "..."}] where:
   - "broken" contains ONE genuine, unambiguous mistake matching the requested pattern.
   - "clean" is the EXACT same sentence with ONLY that 1-to-3-word mistake fixed. Every other word, phrase, casing, slang, contraction, and punctuation MUST be 100% identical between "broken" and "clean". Never shorten or truncate the sentence!
2. "clean": 4 unique clean hard-negative sentences ["...", "..."] that use the exact same tricky word/phrase CORRECTLY (so the model learns NOT to over-trigger!).
If the category is "casual_dev_clean", set "errors": [] and put 20 realistic clean casual tech/dev/chat sentences into "clean".
Mix natural styles: half lowercase casual chat (lowercase "i", no trailing period, occasional slang like "tbh", "gonna", "wanna"), half normal sentence case.
Vary sentence length (6 to 24 words) and wording heavily. Never use em dashes.
Return ONLY valid JSON:
{"errors": [{"broken": "...", "clean": "..."}], "clean": ["..."]}"""


def _is_truncation_pair(broken: str, clean: str) -> bool:
    b_toks = bd._tokens(broken)
    c_toks = bd._tokens(clean)
    if not b_toks or not c_toks or b_toks == c_toks:
        return False
    if len(b_toks) > len(c_toks) and (b_toks[: len(c_toks)] == c_toks or b_toks[-len(c_toks) :] == c_toks):
        return True
    if len(c_toks) > len(b_toks) and (c_toks[: len(b_toks)] == b_toks or c_toks[-len(b_toks) :] == b_toks):
        return True
    return False


async def run_pass_d_targeted(
    num_batches: int,
    cache_path: Path,
    client: httpx.AsyncClient,
    api_key: str,
    model: str,
    tracker: CostTracker,
    concurrency: int,
    seed: int = 42,
) -> list[dict[str, Any]]:
    cache = _load_cache(cache_path)
    rng = random.Random(seed + 99)
    jobs: list[tuple[str, str, str, str, int]] = []
    for idx in range(num_batches):
        cat, pattern = TARGETED_PATTERNS[idx % len(TARGETED_PATTERNS)]
        topic = TARGETED_TOPICS[(idx + rng.randrange(len(TARGETED_TOPICS))) % len(TARGETED_TOPICS)]
        key = _hash_key("pass_d_v2", f"{idx}:{cat}:{pattern}:{topic}")
        jobs.append((key, cat, pattern, topic, idx))

    todo = [job for job in jobs if job[0] not in cache]
    print(
        f"[pass_d:targeted] model={model} batches={len(jobs)} cached={len(jobs) - len(todo)} todo={len(todo)}",
        flush=True,
    )
    if todo:
        sem = asyncio.Semaphore(concurrency)
        done = 0
        t0 = time.monotonic()

        async def run_job(job: tuple[str, str, str, str, int]) -> None:
            nonlocal done
            key, cat, pattern, topic, idx = job
            payload = json.dumps(
                {
                    "batch_id": idx,
                    "category": cat,
                    "pattern": pattern,
                    "topic": topic,
                },
                ensure_ascii=False,
            )
            res = await call_mistral_json(
                client, api_key, model, PASS_D_SYSTEM, payload, tracker, sem, temperature=0.85, max_tokens=2800
            )
            if not res or not isinstance(res, dict):
                return
            cleaned_items: list[dict[str, str]] = []
            for item in res.get("errors") or []:
                if not isinstance(item, dict):
                    continue
                broken = _clean_sentence_text(str(item.get("broken", "")))
                clean = _clean_sentence_text(str(item.get("clean", "")))
                if (
                    broken
                    and clean
                    and broken != clean
                    and EM_DASH not in broken
                    and EM_DASH not in clean
                    and not _is_truncation_pair(broken, clean)
                ):
                    cleaned_items.append({"broken": broken, "clean": clean})
            for sent in res.get("clean") or []:
                if not isinstance(sent, str):
                    continue
                s = _clean_sentence_text(sent)
                if s and EM_DASH not in s:
                    cleaned_items.append({"broken": s, "clean": s})
            record = {"key": key, "category": cat, "items": cleaned_items}
            cache[key] = record
            _append_cache(cache_path, [record])
            done += 1
            if done % 25 == 0 or done == len(todo):
                elapsed = time.monotonic() - t0
                print(
                    f"  [pass_d] {done}/{len(todo)} batches | "
                    f"{elapsed:.1f}s | est ${tracker.total_usd:.3f} | errs={tracker.errors}",
                    flush=True,
                )

        await asyncio.gather(*(run_job(j) for j in todo))

    out: list[dict[str, Any]] = []
    for key, cat, _, _, _ in jobs:
        rec = cache.get(key)
        if not rec:
            continue
        for item in rec.get("items", []):
            out.append({"broken": item["broken"], "clean": item["clean"], "category": cat})
    return out


def _write_jsonl(path: Path, rows: Sequence[dict[str, Any]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as fh:
        for row in rows:
            fh.write(json.dumps(row, ensure_ascii=False) + "\n")


async def run_pipeline(args: argparse.Namespace) -> int:
    import httpx

    api_key = os.environ.get("MISTRAL_API_KEY", "").strip()
    if not api_key:
        raise SystemExit("MISTRAL_API_KEY environment variable is required")

    cfg = PRESETS[args.preset]
    out_dir = Path(args.out_dir)
    cache_dir = out_dir / "cache"
    out_dir.mkdir(parents=True, exist_ok=True)
    cache_dir.mkdir(parents=True, exist_ok=True)

    words = bd.load_word_lists(REPO_ROOT)
    rng = random.Random(args.seed)

    # 1. Build public held-out benchmarks first so their keys are blocked from training!
    eval_jfleg, eval_coedit = build_heldout_public_evals(cfg["eval_jfleg"], cfg["eval_coedit"])
    blocked = load_blocked_eval_keys()
    for row in eval_jfleg + eval_coedit:
        blocked.add(bd._normalized(row["input"]))
        blocked.add(bd._normalized(row["target"]))

    # 2. Stream raw pools (plus extra for held-out casual clean eval & DPO mining).
    raw_casual_total = cfg["casual_raw"] + cfg["eval_casual_clean"] * 2 + cfg["mine_clean"]
    raw_casual_all = stream_casual_pool(raw_casual_total, words, blocked, seed=args.seed)
    raw_gec_all = stream_gec_replay_pool(cfg["gec_raw"] + cfg["mine_errors"], words, blocked, seed=args.seed)

    # Split disjoint chunks BEFORE API processing.
    n_eval_raw = min(cfg["eval_casual_clean"] * 2, len(raw_casual_all) // 5)
    n_mine_raw = min(cfg["mine_clean"], max(0, len(raw_casual_all) - n_eval_raw - cfg["casual_raw"]))
    eval_casual_raw = raw_casual_all[:n_eval_raw]
    mine_clean_raw = raw_casual_all[n_eval_raw : n_eval_raw + n_mine_raw]
    train_casual_raw = raw_casual_all[n_eval_raw + n_mine_raw : n_eval_raw + n_mine_raw + cfg["casual_raw"]]

    mine_gec_raw = raw_gec_all[: cfg["mine_errors"]]
    train_gec_raw = raw_gec_all[cfg["mine_errors"] : cfg["mine_errors"] + cfg["gec_raw"]]

    tracker = CostTracker(max_usd=args.max_usd)

    limits = httpx.Limits(max_connections=args.concurrency + 10, max_keepalive_connections=args.concurrency)
    async with httpx.AsyncClient(limits=limits) as client:
        # Pass A on eval casual pool + training casual pool + unseen DPO clean mining pool
        # so EVERY clean sentence (eval, train, and DPO mining) is genuinely verified clean!
        pass_a_inputs = eval_casual_raw + train_casual_raw + mine_clean_raw
        pass_a_cache = await run_pass_a(
            pass_a_inputs,
            cache_dir / "pass_a.jsonl",
            client,
            api_key,
            args.small_model,
            tracker,
            args.concurrency,
        )

        # Pass B on general GEC replay pairs (train + mine_errors).
        pass_b_cache = await run_pass_b(
            train_gec_raw + mine_gec_raw,
            cache_dir / "pass_b.jsonl",
            client,
            api_key,
            args.small_model,
            tracker,
            args.concurrency,
        )

        # Extract verified clean sentences for eval_casual_clean vs training.
        eval_casual_clean: list[dict[str, Any]] = []
        eval_keys: set[str] = set(blocked)
        for sent in eval_casual_raw:
            rec = pass_a_cache.get(_hash_key("pass_a", sent))
            if not rec or rec.get("status") != "clean":
                continue
            if not bd.verify_pair(sent, sent, words):
                continue
            key = bd._normalized(sent)
            if key in eval_keys:
                continue
            eval_keys.add(key)
            # Keep half as-is, half casually lowercased for realistic typing FP eval.
            s_out, _ = bd.lowercase_casual_pair(sent, sent, rng)
            eval_casual_clean.append(
                {"input": s_out, "target": s_out, "source": "eval_casual_clean", "is_clean": True}
            )
            if len(eval_casual_clean) >= cfg["eval_casual_clean"]:
                break

        train_clean_verified: list[str] = []
        train_real_fixes: list[dict[str, Any]] = []
        for sent in train_casual_raw:
            rec = pass_a_cache.get(_hash_key("pass_a", sent))
            if not rec:
                continue
            status = rec.get("status")
            if status == "clean":
                if bd.verify_pair(sent, sent, words) and bd._normalized(sent) not in eval_keys:
                    train_clean_verified.append(sent)
            elif status == "fixed":
                fixed = rec.get("fixed", "")
                if (
                    fixed
                    and fixed != sent
                    and bd.verify_pair(sent, fixed, words, max_changed_words=3)
                    and bd._normalized(sent) not in eval_keys
                ):
                    train_real_fixes.append(
                        {
                            "input": sent,
                            "target": fixed,
                            "source": "real_casual_fix",
                            "is_clean": False,
                        }
                    )

        print(
            f"[pass_a summary] verified_clean={len(train_clean_verified)} "
            f"real_casual_fixes={len(train_real_fixes)} eval_casual_clean={len(eval_casual_clean)}",
            flush=True,
        )

        # Pass C: Frontier Mistral Large 4 error synthesis on verified clean sentences!
        synth_pool = list(train_clean_verified)
        rng.shuffle(synth_pool)
        # Prioritize confusion-bearing sentences for the homophone synthesis bucket.
        confusion_first = [s for s in synth_pool if bd.has_confusion_word(s, words)]
        other_clean = [s for s in synth_pool if not bd.has_confusion_word(s, words)]
        homophone_inputs = (confusion_first + other_clean)[: cfg["synth_homophone"]]
        used_for_hom = set(homophone_inputs)
        rem = [s for s in synth_pool if s not in used_for_hom]
        if len(rem) < cfg["synth_esl_br"] + cfg["synth_grammar"]:
            rem = synth_pool
        esl_inputs = rem[: cfg["synth_esl_br"]]
        grammar_inputs = rem[cfg["synth_esl_br"] : cfg["synth_esl_br"] + cfg["synth_grammar"]]

        pass_c_hom = await run_pass_c_category(
            "homophone",
            homophone_inputs,
            cache_dir / "pass_c_homophone.jsonl",
            client,
            api_key,
            args.large_model,
            tracker,
            max(4, args.concurrency // 2),
        )
        pass_c_esl = await run_pass_c_category(
            "esl_br",
            esl_inputs,
            cache_dir / "pass_c_esl_br.jsonl",
            client,
            api_key,
            args.large_model,
            tracker,
            max(4, args.concurrency // 2),
        )
        pass_c_gram = await run_pass_c_category(
            "grammar",
            grammar_inputs,
            cache_dir / "pass_c_grammar.jsonl",
            client,
            api_key,
            args.large_model,
            tracker,
            max(4, args.concurrency // 2),
        )

        # Pass D: Targeted diverse synthesis for PT-BR/ESL, hard homophones, real-word typos, and dev clean!
        pass_d_items = await run_pass_d_targeted(
            cfg["targeted_batches"],
            cache_dir / "pass_d_targeted.jsonl",
            client,
            api_key,
            args.large_model,
            tracker,
            args.concurrency,
            seed=args.seed,
        )

    # -----------------------------------------------------------------------
    # Assemble final deduplicated datasets
    # -----------------------------------------------------------------------
    all_train_pairs: list[dict[str, Any]] = []
    seen_train: set[str] = set(eval_keys)

    def add_train(inp: str, tgt: str, source: str, apply_casual: bool = False) -> bool:
        if apply_casual:
            inp, tgt = bd.lowercase_casual_pair(inp, tgt, rng)
        if not bd.verify_pair(inp, tgt, words, max_changed_words=4):
            return False
        key = bd._normalized(inp)
        if not key or key in seen_train:
            return False
        seen_train.add(key)
        all_train_pairs.append(
            {
                "input": inp,
                "target": tgt,
                "source": source,
                "is_clean": inp == tgt,
            }
        )
        return True

    # 1. Clean casual identity + homophone hard negatives (from verified Pass A clean).
    hard_neg_clean = [s for s in train_clean_verified if bd.has_confusion_word(s, words)]
    other_verified_clean = [s for s in train_clean_verified if not bd.has_confusion_word(s, words)]
    rng.shuffle(hard_neg_clean)
    rng.shuffle(other_verified_clean)

    for s in hard_neg_clean:
        add_train(s, s, "clean_homophone_neg", apply_casual=True)
    for s in other_verified_clean:
        add_train(s, s, "clean_casual", apply_casual=True)

    # 2. Real human casual fixes mined from Reddit/TLDR/OASST2 in Pass A.
    for row in train_real_fixes:
        add_train(row["input"], row["target"], "real_casual_fix", apply_casual=False)

    # 3. Verified general GEC replay (CoEdIT + C4-200M judged "keep" in Pass B).
    for pair in train_gec_raw:
        rec = pass_b_cache.get(_hash_key("pass_b", f"{pair['input']}\t{pair['target']}"))
        if rec and rec.get("verdict") == "keep":
            add_train(pair["input"], pair["target"], f"gec_{pair['origin']}", apply_casual=True)

    # 4. Mistral Large 4 synthesized errors (homophones, PT-BR/ESL, everyday grammar).
    for cat_name, cache_map, inputs in (
        ("mistral_homophone", pass_c_hom, homophone_inputs),
        ("mistral_esl_br", pass_c_esl, esl_inputs),
        ("mistral_grammar", pass_c_gram, grammar_inputs),
    ):
        for clean in inputs:
            rec = cache_map.get(_hash_key(f"pass_c_{cat_name.removeprefix('mistral_')}", clean))
            if not rec:
                continue
            broken = rec.get("broken", "")
            if broken and broken != clean:
                add_train(broken, clean, cat_name, apply_casual=True)

    # 4b. Targeted Pass D pairs (both errors and clean hard negatives).
    for item in pass_d_items:
        broken = item["broken"]
        clean = item["clean"]
        cat = item["category"]
        if broken == clean:
            src = "clean_dev_targeted" if cat == "casual_dev_clean" else "clean_targeted_neg"
            add_train(broken, clean, src, apply_casual=False)
        else:
            add_train(broken, clean, f"targeted_{cat}", apply_casual=False)

    # 5. Programmatic homophones + Brazilian grammar rules (free, covers all 150+ confusions.txt groups).
    if cfg["programmatic"] > 0 and train_clean_verified:
        prog_pool = list(train_clean_verified)
        rng.shuffle(prog_pool)
        prog_added = 0
        for s in prog_pool:
            if prog_added >= cfg["programmatic"]:
                break
            corrupted = bd.corrupt_homophone(s, words, rng)
            if corrupted and add_train(corrupted, s, "prog_homophone", apply_casual=True):
                prog_added += 1
                continue
            corrupted = bd.corrupt_grammar(s, rng)
            if corrupted and add_train(corrupted, s, "prog_grammar", apply_casual=True):
                prog_added += 1

    # 6. Fold in Mend's local history.jsonl if present and requested.
    if args.history and Path(args.history).is_file():
        for row in bd.load_history_pairs(Path(args.history), words):
            add_train(row["input"], row["target"], row["source"], apply_casual=False)

    # Stratified train / val split (5% val, capped at cfg["val_max"]).
    by_source: dict[str, list[dict[str, Any]]] = {}
    for row in all_train_pairs:
        by_source.setdefault(row["source"], []).append(row)

    train_rows: list[dict[str, Any]] = []
    val_rows: list[dict[str, Any]] = []
    val_ratio = min(0.08, cfg["val_max"] / max(1, len(all_train_pairs)))
    for src, rows in sorted(by_source.items()):
        rng.shuffle(rows)
        n_val = max(1, int(round(len(rows) * val_ratio))) if len(rows) >= 10 else 0
        val_rows.extend(rows[:n_val])
        train_rows.extend(rows[n_val:])

    rng.shuffle(train_rows)
    rng.shuffle(val_rows)

    # 7. Unseen DPO mining pools (strictly disjoint from train & val & eval, AND Pass A verified!).
    mine_clean_rows: list[dict[str, Any]] = []
    for s in mine_clean_raw:
        rec = pass_a_cache.get(_hash_key("pass_a", s))
        if not rec or rec.get("status") != "clean":
            continue
        if not bd.verify_pair(s, s, words):
            continue
        key = bd._normalized(s)
        if key in seen_train:
            continue
        seen_train.add(key)
        s_out, _ = bd.lowercase_casual_pair(s, s, rng)
        mine_clean_rows.append({"input": s_out, "target": s_out, "source": "mine_clean", "is_clean": True})

    mine_error_rows: list[dict[str, Any]] = []
    for pair in mine_gec_raw:
        rec = pass_b_cache.get(_hash_key("pass_b", f"{pair['input']}\t{pair['target']}"))
        if not rec or rec.get("verdict") != "keep":
            continue
        inp, tgt = bd.lowercase_casual_pair(pair["input"], pair["target"], rng)
        key = bd._normalized(inp)
        if key in seen_train or not bd.verify_pair(inp, tgt, words, max_changed_words=4):
            continue
        seen_train.add(key)
        mine_error_rows.append(
            {"input": inp, "target": tgt, "source": f"mine_{pair['origin']}", "is_clean": False}
        )

    # Write all outputs.
    _write_jsonl(out_dir / "train.jsonl", train_rows)
    _write_jsonl(out_dir / "val.jsonl", val_rows)
    _write_jsonl(out_dir / "eval_jfleg.jsonl", eval_jfleg)
    _write_jsonl(out_dir / "eval_coedit_gec.jsonl", eval_coedit)
    _write_jsonl(out_dir / "eval_casual_clean.jsonl", eval_casual_clean)
    _write_jsonl(out_dir / "unseen_mine_clean.jsonl", mine_clean_rows)
    _write_jsonl(out_dir / "unseen_mine_errors.jsonl", mine_error_rows)

    summary = {
        "preset": args.preset,
        "train_count": len(train_rows),
        "val_count": len(val_rows),
        "train_clean_share": round(
            sum(1 for r in train_rows if r["is_clean"]) / max(1, len(train_rows)), 4
        ),
        "train_by_source": dict(Counter(r["source"] for r in train_rows)),
        "eval_counts": {
            "jfleg": len(eval_jfleg),
            "coedit_gec": len(eval_coedit),
            "casual_clean": len(eval_casual_clean),
        },
        "mine_counts": {
            "clean": len(mine_clean_rows),
            "errors": len(mine_error_rows),
        },
        "cost": {
            "total_usd": round(tracker.total_usd, 4),
            "prompt_tokens": tracker.prompt_tokens,
            "completion_tokens": tracker.completion_tokens,
            "requests": tracker.requests,
            "errors": tracker.errors,
            "by_model": tracker.by_model,
        },
    }
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")

    print("\n=== DATASET BUILD COMPLETE ===", flush=True)
    print(json.dumps(summary, indent=2), flush=True)

    # Print sample generated pairs from each major category for immediate human inspection.
    print("\n=== SAMPLE PAIRS ===", flush=True)
    for src_name in (
        "clean_homophone_neg",
        "real_casual_fix",
        "gec_coedit",
        "mistral_homophone",
        "mistral_esl_br",
        "targeted_homophone_hard",
        "targeted_esl_br_targeted",
        "clean_dev_targeted",
        "mistral_grammar",
    ):
        samples = [r for r in train_rows if r["source"] == src_name][:3]
        if not samples:
            continue
        print(f"\n[{src_name}]")
        for s in samples:
            if s["is_clean"]:
                print(f"  CLEAN: {s['input']}")
            else:
                print(f"  IN : {s['input']}")
                print(f"  OUT: {s['target']}")
    return 0


def parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Build a Mistral-curated training and eval dataset for Mend v1."
    )
    parser.add_argument("--preset", choices=sorted(PRESETS.keys()), default="smoke")
    parser.add_argument("--out-dir", type=Path, default=SCRIPT_DIR / "data" / "smoke")
    parser.add_argument("--small-model", default="deepseek-v4-1-flash-1017")
    parser.add_argument("--large-model", default="deepseek-v4-1-flash-1017")
    parser.add_argument("--concurrency", type=int, default=16)
    parser.add_argument("--max-usd", type=float, default=25.0)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--history", type=Path, default=None)
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    return asyncio.run(run_pipeline(parse_args(argv)))


if __name__ == "__main__":
    raise SystemExit(main())
