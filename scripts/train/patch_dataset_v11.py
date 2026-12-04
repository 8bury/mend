"""Patch the 3 gaps found in v1.0 to build dataset v1.1 (~110k pairs) using MIT DeepSeek v4.1 Flash.

Starts from `scripts/train/data/full/` and adds:
1. ~3,500 "look-alike" clean hard negatives (correct uses of wait, search, pretend,
   actually, parents, support, make, have, discuss, assist, resume, library, etc.).
2. ~5,000 realistic everyday keyboard typos (programmatic, $0 cost).
3. ~6,000 scrubbed Brazilian-English / ESL + dropped-subject pairs (DeepSeek generated
   and DeepSeek Pass-B judged at temperature 0.0).

Strictly deduplicates against all eval suites and Mend's TOML corpus.
"""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import random
import re
import shutil
import sys
import time
from collections import Counter
from pathlib import Path
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[1]
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import build_dataset as bd
import mistral_dataset as md

COMMON_TYPOS: dict[str, str] = {
    "the": "teh",
    "receive": "recieve",
    "received": "recieved",
    "because": "becuase",
    "their": "thier",
    "definitely": "definately",
    "until": "untill",
    "separate": "seperate",
    "weird": "wierd",
    "occurred": "occured",
    "believe": "beleive",
    "friend": "freind",
    "friends": "freinds",
    "through": "thruogh",
    "thought": "thougth",
    "different": "diffrent",
    "probably": "probaly",
    "really": "realy",
    "tomorrow": "tommorow",
    "recommend": "reccomend",
    "necessary": "neccessary",
    "calendar": "calender",
    "environment": "enviroment",
    "government": "goverment",
    "language": "langauge",
    "library": "libary",
    "achieve": "acheive",
    "business": "buisness",
    "immediately": "immediatly",
    "independent": "independant",
    "maintenance": "maintenence",
    "noticeable": "noticable",
    "occasion": "occassion",
    "schedule": "scedule",
    "successful": "succesful",
    "actually": "actualy",
    "especially": "especialy",
    "finally": "finaly",
    "usually": "usualy",
    "basically": "basicaly",
    "completely": "completly",
    "knowledge": "knowlege",
    "reference": "refrence",
    "restaurant": "restaraunt",
    "sentence": "sentance",
    "whether": "wether",
    "which": "wich",
    "with": "wiht",
    "have": "ahve",
    "just": "jsut",
    "like": "liek",
    "make": "mkae",
    "more": "mroe",
    "some": "soem",
    "that": "taht",
    "them": "tehm",
    "they": "tehy",
    "this": "tihs",
    "time": "tiem",
    "what": "waht",
    "when": "wehn",
    "will": "wlil",
    "work": "wrok",
    "your": "yrou",
    "people": "poeple",
    "should": "shoudl",
    "would": "woudl",
    "could": "coudl",
    "about": "abuot",
    "first": "frist",
    "going": "giong",
    "great": "gaert",
    "still": "sitll",
    "think": "thnik",
    "before": "beofre",
    "after": "afetr",
    "always": "alwyas",
    "around": "aroudn",
    "between": "betwen",
    "change": "chagne",
    "check": "cehck",
    "issue": "isuse",
    "build": "biuld",
    "server": "sevrer",
    "update": "upadte",
    "problem": "problme",
    "message": "mesage",
    "project": "porject",
    "already": "alraedy",
    "another": "anohter",
    "nothing": "nothign",
    "something": "somethign",
    "everything": "everythign",
}

_WORD_RE = re.compile(r"[A-Za-z]+")

LOOKALIKE_CLEAN_PATTERNS: tuple[str, ...] = (
    "correct use of 'wait' WITHOUT 'for' (e.g. waited her turn, wait your turn, waiting tables, wait a second, wait a minute, wait until tomorrow, can't wait)",
    "correct use of 'search' WITH a direct object (e.g. searched a job board for openings, searched the codebase, searched the logs, searched my pockets for keys)",
    "correct use of 'pretend' meaning act/make-believe (e.g. kids love to pretend, don't pretend you didn't see that, pretending to be asleep)",
    "correct use of 'actually' meaning in fact/surprisingly (e.g. actually that works great, i actually prefer vim, it's actually pretty fast)",
    "correct use of 'parents' meaning mother and father (e.g. visiting my parents this weekend, my parents loved the movie)",
    "correct use of 'support' meaning help/back/be compatible with (e.g. i want to support this project, does it support wayland, thanks for the support)",
    "correct use of 'make' in natural English idioms (e.g. make a decision, make sense, make sure, make a list, make a point, make dinner, make a mistake)",
    "correct use of 'have' for possession/experience (e.g. i have 20 tabs open, we have a bug in prod, have a nice trip, have you tried rebooting)",
    "correct use of 'assist' meaning help (e.g. happy to assist with the rollout, she assisted the lead engineer, roadside assistance)",
    "correct use of 'resume' meaning continue or CV (e.g. resume the download, updated my resume, we'll resume after lunch)",
    "correct use of 'library', 'fabric', 'sensible', 'push' in normal tech and everyday English (e.g. rust library, cotton fabric, sensible defaults, push to main)",
    "correct use of 'discuss', 'depend on', 'focus on', 'explain to me', 'on the weekend', 'go home', 'married to' (zero errors, natural casual or normal case)",
    "correct use of 'since' with a start point and 'for' with a duration (e.g. i've worked here since 2019, lived here for three years, since monday)",
    "correct casual tech/dev chat with filenames (README.md, ROADMAP.md, Cargo.toml), timings (900ms, 12ms), slang (tbh, ngl, gonna, wanna, imo), and lowercase i",
)

ESL_BR_BOOST_PATTERNS: tuple[str, ...] = (
    "dropped dummy subject 'it' before is/was (e.g. 'is just a bug in the parser' -> \"it's just a bug in the parser\", 'is raining outside' -> \"it's raining outside\", 'was really fun' -> 'it was really fun')",
    "calque 'make a question' / 'made a question' -> 'ask a question' / 'asked a question'",
    "calque 'explain me' / 'explained me' -> 'explain to me' / 'explained to me'",
    "calque 'in the weekend' / 'in the weekends' -> 'on the weekend' / 'on the weekends'",
    "calque 'go to home' / 'went to home' / 'arrive in home' -> 'go home' / 'went home' / 'get home'",
    "calque 'discuss about' / 'discussing about' -> 'discuss' / 'discussing'",
    "calque 'depend of' / 'depends of' -> 'depend on' / 'depends on'",
    "calque 'focus in' / 'focused in' -> 'focus on' / 'focused on'",
    "calque 'married with' -> 'married to'",
    "calque 'waiting [person/bus/reply]' missing 'for' -> 'waiting for [person/bus/reply]' (ONLY where 'for' is truly required, never 'wait her turn')",
    "calque 'listen music' / 'listening podcast' missing 'to' -> 'listen to music' / 'listening to a podcast'",
    "calque 'have' for existence ('have a bug here' -> 'there is a bug here', 'have many people' -> 'there are many people')",
    "calque 'i have X years' -> 'i am X years old'",
    "calque 'work/live here since [duration]' ('live here since 3 years' -> 'have lived here for 3 years', 'work here since 2019' -> \"have worked here since 2019\")",
    "uncountable plurals ('informations' -> 'information', 'advices' -> 'advice', 'feedbacks' -> 'feedback', 'softwares' -> 'software', 'equipments' -> 'equipment', 'homeworks' -> 'homework'), keeping verb agreement right ('the informations are' -> 'the information is')",
    "false cognates: 'pretend' -> 'intend/plan', 'actually' -> 'currently', 'parents' -> 'relatives', 'assist' -> 'attend', 'resume' -> 'summarize', 'sensible' -> 'sensitive', 'library' -> 'bookstore', 'fabric' -> 'factory'",
    "negated verb agreement ('it doesn't knows' -> 'it doesn't know', 'she don't like' -> 'she doesn't like', 'he didn't went' -> 'he didn't go')",
    "countable quantifier ('there is so much people' -> 'there are so many people', 'too much bugs' -> 'too many bugs')",
    "agreement & Portuguese calques ('i am agree' -> 'i agree', 'i have sure' -> 'i am sure', 'take a decision' -> 'make a decision', 'think in' -> 'think of/about')",
)

LOOKALIKE_SYSTEM = """You are writing 20 diverse, natural, 100% CORRECT everyday English sentences for Mend, a casual-friendly grammar checker.
Every sentence MUST use the requested word/pattern CORRECTLY so the grammar checker learns NOT to falsely flag it!
Mix styles: half lowercase casual chat (lowercase "i", no trailing period, occasional slang like "tbh", "gonna", "wanna"), half normal sentence case.
Length: 6 to 24 words. Zero spelling mistakes, zero grammar mistakes, zero em dashes.
Return ONLY valid JSON:
{"clean": ["sentence 1", "sentence 2", ...]}"""

ESL_BOOST_SYSTEM = """You are creating 18 ultra-realistic everyday English error pairs for Mend, a casual-friendly grammar checker helping Brazilian Portuguese and ESL speakers.
Given a specific pattern and topic, produce 18 unique pairs [{"broken": "...", "clean": "..."}] where:
- "broken" has ONE genuine, unambiguous mistake matching the requested pattern.
- "clean" is the EXACT same sentence with ONLY that 1-to-3-word mistake fixed. Every other word, casing, slang, contraction, and punctuation MUST be 100% identical between "broken" and "clean". Never shorten or truncate the sentence!
Mix natural styles: half lowercase casual chat (lowercase "i", no trailing period), half normal sentence case.
Vary topics and wording heavily. Length 6 to 24 words. Never use em dashes.
Return ONLY valid JSON:
{"errors": [{"broken": "...", "clean": "..."}]}"""


def inject_keyboard_typo(text: str, words: bd.WordLists, rng: random.Random) -> str | None:
    """Inject 1 realistic keyboard typo (or 2 with 20% probability) into a clean sentence."""
    blocked = bd._blocked_spans(text)
    candidates: list[tuple[int, int, str, str]] = []
    for match in _WORD_RE.finditer(text):
        start, end = match.span()
        raw = match.group(0)
        low = raw.lower()
        if not bd._is_standalone(text, start, end) or bd._inside(blocked, start, end):
            continue
        if low in words.dev_tools or low in words.abbreviations:
            continue
        # Skip proper nouns mid-sentence and ALL-CAPS acronyms.
        if raw.isupper() or (start > 0 and raw[0].isupper()):
            continue
        if low in COMMON_TYPOS:
            candidates.append((start, end, raw, bd._match_case(raw, COMMON_TYPOS[low])))
        elif len(low) >= 5 and low not in words.confusions:
            # Adjacent interior transposition (preserves first & last char, very natural typo).
            pos = rng.randrange(1, len(low) - 2)
            if low[pos] != low[pos + 1]:
                mutated = low[:pos] + low[pos + 1] + low[pos] + low[pos + 2 :]
                if mutated != low and mutated not in words.confusions:
                    candidates.append((start, end, raw, bd._match_case(raw, mutated)))
    if not candidates:
        return None
    # Prefer curated common typos when available.
    common = [c for c in candidates if c[2].lower() in COMMON_TYPOS]
    pool = common if (common and rng.random() < 0.7) else candidates
    n_edits = 2 if (len(pool) >= 2 and rng.random() < 0.2) else 1
    chosen = rng.sample(pool, k=n_edits)
    chosen.sort(key=lambda x: x[0], reverse=True)
    out = text
    for start, end, _raw, repl in chosen:
        out = out[:start] + repl + out[end:]
    return out if out != text else None


async def run_patch(args: argparse.Namespace) -> int:
    import httpx

    api_key = os.environ.get("MISTRAL_API_KEY", "").strip()
    if not api_key:
        raise SystemExit("MISTRAL_API_KEY is required")

    base_dir = Path(args.base_dir)
    out_dir = Path(args.out_dir)
    cache_dir = out_dir / "cache"
    out_dir.mkdir(parents=True, exist_ok=True)
    cache_dir.mkdir(parents=True, exist_ok=True)

    words = bd.load_word_lists(REPO_ROOT)
    rng = random.Random(args.seed)

    # Copy eval and unseen mining files unchanged so benchmarks stay 100% apples-to-apples!
    eval_keys = md.load_blocked_eval_keys()
    for fname in (
        "eval_jfleg.jsonl",
        "eval_coedit_gec.jsonl",
        "eval_casual_clean.jsonl",
        "unseen_mine_clean.jsonl",
        "unseen_mine_errors.jsonl",
    ):
        src = base_dir / fname
        if src.is_file():
            shutil.copy2(src, out_dir / fname)
            for line in src.read_text(encoding="utf-8").splitlines():
                if not line.strip():
                    continue
                obj = json.loads(line)
                eval_keys.add(bd._normalized(obj.get("input", "")))
                eval_keys.add(bd._normalized(obj.get("target", "")))

    base_train = [
        json.loads(l) for l in (base_dir / "train.jsonl").read_text(encoding="utf-8").splitlines() if l.strip()
    ]
    base_val = [
        json.loads(l) for l in (base_dir / "val.jsonl").read_text(encoding="utf-8").splitlines() if l.strip()
    ]
    seen: set[str] = set(eval_keys)
    for row in base_train + base_val:
        seen.add(bd._normalized(row["input"]))

    tracker = md.CostTracker(max_usd=args.max_usd)
    limits = httpx.Limits(max_connections=args.concurrency + 8, max_keepalive_connections=args.concurrency)

    lookalike_clean: list[str] = []
    esl_candidates: list[dict[str, str]] = []

    async with httpx.AsyncClient(limits=limits) as client:
        sem = asyncio.Semaphore(args.concurrency)

        # 1. Generate look-alike clean hard negatives (~200 batches x 20 = ~4,000 raw).
        look_cache_path = cache_dir / "lookalike_clean.jsonl"
        look_cache = md._load_cache(look_cache_path)
        look_jobs = []
        for idx in range(args.lookalike_batches):
            pat = LOOKALIKE_CLEAN_PATTERNS[idx % len(LOOKALIKE_CLEAN_PATTERNS)]
            topic = md.TARGETED_TOPICS[(idx + rng.randrange(len(md.TARGETED_TOPICS))) % len(md.TARGETED_TOPICS)]
            key = md._hash_key("lookalike_v11", f"{idx}:{pat}:{topic}")
            look_jobs.append((key, pat, topic, idx))
        todo_look = [j for j in look_jobs if j[0] not in look_cache]
        print(f"[v1.1 lookalike_clean] batches={len(look_jobs)} todo={len(todo_look)}", flush=True)
        done = 0
        t0 = time.monotonic()

        async def do_look(job: tuple[str, str, str, int]) -> None:
            nonlocal done
            key, pat, topic, idx = job
            payload = json.dumps({"batch_id": idx, "pattern": pat, "topic": topic}, ensure_ascii=False)
            res = await md.call_mistral_json(
                client, api_key, args.model, LOOKALIKE_SYSTEM, payload, tracker, sem, temperature=0.85, max_tokens=2200
            )
            if not res or not isinstance(res.get("clean"), list):
                return
            items = [
                md._clean_sentence_text(s)
                for s in res["clean"]
                if isinstance(s, str) and s.strip() and md.EM_DASH not in s
            ]
            rec = {"key": key, "items": items}
            look_cache[key] = rec
            md._append_cache(look_cache_path, [rec])
            done += 1
            if done % 25 == 0 or done == len(todo_look):
                print(
                    f"  [lookalike] {done}/{len(todo_look)} | {time.monotonic() - t0:.1f}s | est ${tracker.total_usd:.3f}",
                    flush=True,
                )

        if todo_look:
            await asyncio.gather(*(do_look(j) for j in todo_look))
        for key, _, _, _ in look_jobs:
            rec = look_cache.get(key)
            if rec:
                lookalike_clean.extend(rec.get("items", []))

        # Verify lookalike clean sentences through Pass A so zero accidental typos slip into clean!
        pass_a_look = await md.run_pass_a(
            lookalike_clean,
            cache_dir / "lookalike_verify.jsonl",
            client,
            api_key,
            args.model,
            tracker,
            args.concurrency,
        )
        verified_lookalike = [
            s
            for s in lookalike_clean
            if (pass_a_look.get(md._hash_key("pass_a", s)) or {}).get("status") == "clean"
        ]
        print(f"[v1.1 lookalike verified] {len(verified_lookalike)}/{len(lookalike_clean)} clean", flush=True)

        # 2. Generate Brazilian/ESL + dropped-subject boost pairs (~450 batches x 18 = ~8,100 raw).
        esl_cache_path = cache_dir / "esl_boost.jsonl"
        esl_cache = md._load_cache(esl_cache_path)
        esl_jobs = []
        for idx in range(args.esl_batches):
            pat = ESL_BR_BOOST_PATTERNS[idx % len(ESL_BR_BOOST_PATTERNS)]
            topic = md.TARGETED_TOPICS[(idx + rng.randrange(len(md.TARGETED_TOPICS))) % len(md.TARGETED_TOPICS)]
            key = md._hash_key("esl_boost_v11", f"{idx}:{pat}:{topic}")
            esl_jobs.append((key, pat, topic, idx))
        todo_esl = [j for j in esl_jobs if j[0] not in esl_cache]
        print(f"[v1.1 esl_boost] batches={len(esl_jobs)} todo={len(todo_esl)}", flush=True)
        done = 0
        t0 = time.monotonic()

        async def do_esl(job: tuple[str, str, str, int]) -> None:
            nonlocal done
            key, pat, topic, idx = job
            payload = json.dumps({"batch_id": idx, "pattern": pat, "topic": topic}, ensure_ascii=False)
            res = await md.call_mistral_json(
                client, api_key, args.model, ESL_BOOST_SYSTEM, payload, tracker, sem, temperature=0.85, max_tokens=2800
            )
            if not res or not isinstance(res.get("errors"), list):
                return
            items = []
            for item in res["errors"]:
                if not isinstance(item, dict):
                    continue
                b = md._clean_sentence_text(str(item.get("broken", "")))
                c = md._clean_sentence_text(str(item.get("clean", "")))
                if b and c and b != c and md.EM_DASH not in b and md.EM_DASH not in c and not md._is_truncation_pair(b, c):
                    items.append({"input": b, "target": c, "origin": "esl_br_v11"})
            rec = {"key": key, "items": items}
            esl_cache[key] = rec
            md._append_cache(esl_cache_path, [rec])
            done += 1
            if done % 25 == 0 or done == len(todo_esl):
                print(
                    f"  [esl_boost] {done}/{len(todo_esl)} | {time.monotonic() - t0:.1f}s | est ${tracker.total_usd:.3f}",
                    flush=True,
                )

        if todo_esl:
            await asyncio.gather(*(do_esl(j) for j in todo_esl))
        for key, _, _, _ in esl_jobs:
            rec = esl_cache.get(key)
            if rec:
                esl_candidates.extend(rec.get("items", []))

        # Judge ALL esl_boost candidates with Pass B (temp=0.0) so noisy synthetic rows are scrubbed!
        pass_b_esl = await md.run_pass_b(
            esl_candidates,
            cache_dir / "esl_boost_verify.jsonl",
            client,
            api_key,
            args.model,
            tracker,
            args.concurrency,
        )

    # 3. Assemble new rows (lookalike clean + keyboard typos + verified ESL boost).
    new_rows: list[dict[str, Any]] = []

    def try_add(inp: str, tgt: str, source: str) -> bool:
        if not bd.verify_pair(inp, tgt, words, max_changed_words=4):
            return False
        key = bd._normalized(inp)
        if not key or key in seen:
            return False
        seen.add(key)
        new_rows.append({"input": inp, "target": tgt, "source": source, "is_clean": inp == tgt})
        return True

    for s in verified_lookalike:
        try_add(s, s, "clean_lookalike_v11")

    for pair in esl_candidates:
        rec = pass_b_esl.get(md._hash_key("pass_b", f"{pair['input']}\t{pair['target']}"))
        if rec and rec.get("verdict") == "keep":
            try_add(pair["input"], pair["target"], "esl_br_v11")

    # Programmatic keyboard typos from existing verified clean sentences (free!).
    clean_pool = [r["input"] for r in base_train if r.get("is_clean")]
    rng.shuffle(clean_pool)
    typos_added = 0
    for s in clean_pool:
        if typos_added >= args.typo_count:
            break
        broken = inject_keyboard_typo(s, words, rng)
        if broken and try_add(broken, s, "prog_keyboard_typo"):
            typos_added += 1

    # Stratified split of new_rows (96% train / 4% val).
    by_src: dict[str, list[dict[str, Any]]] = {}
    for row in new_rows:
        by_src.setdefault(row["source"], []).append(row)

    new_train: list[dict[str, Any]] = []
    new_val: list[dict[str, Any]] = []
    for src, rows in sorted(by_src.items()):
        rng.shuffle(rows)
        n_val = max(1, int(round(len(rows) * 0.04))) if len(rows) >= 25 else 0
        new_val.extend(rows[:n_val])
        new_train.extend(rows[n_val:])

    final_train = base_train + new_train
    final_val = base_val + new_val
    rng.shuffle(final_train)
    rng.shuffle(final_val)

    md._write_jsonl(out_dir / "train.jsonl", final_train)
    md._write_jsonl(out_dir / "val.jsonl", final_val)

    summary = {
        "version": "v1.1",
        "train_count": len(final_train),
        "val_count": len(final_val),
        "added_train": dict(Counter(r["source"] for r in new_train)),
        "added_val": dict(Counter(r["source"] for r in new_val)),
        "train_clean_share": round(
            sum(1 for r in final_train if r["is_clean"]) / max(1, len(final_train)), 4
        ),
        "patch_cost_usd": round(tracker.total_usd, 4),
        "requests": tracker.requests,
        "errors": tracker.errors,
    }
    (out_dir / "summary_v11.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    print("\n=== DATASET V1.1 PATCH COMPLETE ===", flush=True)
    print(json.dumps(summary, indent=2), flush=True)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Build Mend v1.1 patched dataset.")
    parser.add_argument("--base-dir", type=Path, default=SCRIPT_DIR / "data" / "full")
    parser.add_argument("--out-dir", type=Path, default=SCRIPT_DIR / "data" / "v11")
    parser.add_argument("--model", default="deepseek-v4-1-flash-1017")
    parser.add_argument("--lookalike-batches", type=int, default=200)
    parser.add_argument("--esl-batches", type=int, default=450)
    parser.add_argument("--typo-count", type=int, default=5000)
    parser.add_argument("--concurrency", type=int, default=24)
    parser.add_argument("--max-usd", type=float, default=3.0)
    parser.add_argument("--seed", type=int, default=11)
    return asyncio.run(run_patch(parser.parse_args()))


if __name__ == "__main__":
    raise SystemExit(main())
