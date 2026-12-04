"""Build balanced training data for Mend's casual English T5 corrector.

Two sources feed the dataset: clean sentences that get corrupted on purpose,
and Mend's own correction history. Everything here is standard library only, so
a Colab notebook can import this module without installing anything.

The public helpers (`load_word_lists`, `corrupt_homophone`, `corrupt_grammar`,
`lowercase_casual_pair`, `verify_pair`, `load_history_pairs` and
`build_programmatic_dataset`) are the contract the training notebook relies on.
Keep their names and signatures stable.
"""

from __future__ import annotations

import argparse
import difflib
import json
import random
import re
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Callable, Iterator, NamedTuple, Sequence

EM_DASH = "\u2014"

IDENTITY_SHARE = 0.45
HOMOPHONE_SHARE = 0.30

MIN_WORDS = 3
MAX_WORDS = 80
MAX_CHANGED_WORDS = 3

CASUAL_LOWERCASE_PROBABILITY = 0.5
CASUAL_DROP_PERIOD_PROBABILITY = 0.5

WORDS_SUBDIR = Path("crates") / "mend-core" / "words"

_WORD_RE = re.compile(r"[A-Za-z]+")
_URL_RE = re.compile(r"(?:https?://|www\.)\S+|\b[\w.+-]+@[\w.-]+\.\w+", re.IGNORECASE)
_JOIN_CHARS = "_-./\\@"
_TOKEN_RE = re.compile(r"[a-z0-9]+")
_NON_WORD_RE = re.compile(r"[^a-z0-9\s]")
_BARE_I_RE = re.compile(r"(?<![\w'])I(?![\w'\u2019])")
_I_APOSTROPHE_RE = re.compile(r"(?<![\w'])I(?=['\u2019])")

Edit = tuple[int, int, str]


@dataclass
class WordLists:
    """The word lists Mend's checker ships with, loaded from the repo."""

    confusions: dict[str, list[str]]
    abbreviations: set[str]
    dev_tools: set[str]
    contractions: set[str]


def _read_word_list(path: Path) -> list[str]:
    """Read one of the plain word list files: one entry per line, no comments."""
    try:
        raw = path.read_text(encoding="utf-8")
    except OSError:
        return []
    entries: list[str] = []
    for line in raw.splitlines():
        entry = line.strip()
        if not entry or entry.startswith("#"):
            continue
        entries.append(entry.lower())
    return entries


def load_word_lists(repo_root: Path) -> WordLists:
    """Load the four word lists that ship with `mend-core`.

    `confusions.txt` holds comma separated groups such as `then,than`, and every
    word in a group points at the other members of the same group. The other
    three files are one word per line.
    """
    words_dir = Path(repo_root) / WORDS_SUBDIR

    confusions: dict[str, list[str]] = {}
    for line in _read_word_list(words_dir / "confusions.txt"):
        group = [part.strip() for part in line.split(",")]
        group = [part for part in group if part]
        if len(group) < 2:
            continue
        for word in group:
            others = confusions.setdefault(word, [])
            for other in group:
                if other != word and other not in others:
                    others.append(other)

    return WordLists(
        confusions=confusions,
        abbreviations=set(_read_word_list(words_dir / "abbreviations.txt")),
        dev_tools=set(_read_word_list(words_dir / "dev-tools.txt")),
        contractions=set(_read_word_list(words_dir / "contractions.txt")),
    )


def _code_spans(text: str) -> list[tuple[int, int]]:
    """Spans covered by backticks, paired in reading order."""
    spans: list[tuple[int, int]] = []
    opened_at: int | None = None
    for index, char in enumerate(text):
        if char != "`":
            continue
        if opened_at is None:
            opened_at = index
        else:
            spans.append((opened_at, index + 1))
            opened_at = None
    if opened_at is not None:
        spans.append((opened_at, len(text)))
    return spans


def _url_spans(text: str) -> list[tuple[int, int]]:
    return [match.span() for match in _URL_RE.finditer(text)]


def _inside(spans: Sequence[tuple[int, int]], start: int, end: int) -> bool:
    return any(start >= span_start and end <= span_end for span_start, span_end in spans)


def _is_standalone(text: str, start: int, end: int) -> bool:
    """True when `text[start:end]` is a plain word, not part of an identifier."""
    if start > 0:
        before = text[start - 1]
        if before.isalnum() or before == "_":
            return False
        if before in _JOIN_CHARS and start >= 2:
            far = text[start - 2]
            if far.isalnum() or far == "_":
                return False
    if end < len(text):
        after = text[end]
        if after.isalnum() or after == "_":
            return False
        if after in _JOIN_CHARS and end + 1 < len(text):
            far = text[end + 1]
            if far.isalnum() or far == "_":
                return False
    return True


def _blocked_spans(text: str) -> list[tuple[int, int]]:
    return _code_spans(text) + _url_spans(text)


def _confusion_candidates(text: str, words: WordLists) -> Iterator[tuple[int, int, str]]:
    """Yield `(start, end, word)` for every standalone confusion word in `text`."""
    blocked = _blocked_spans(text)
    for match in _WORD_RE.finditer(text):
        start, end = match.span()
        word = match.group(0).lower()
        if word not in words.confusions:
            continue
        if not _is_standalone(text, start, end):
            continue
        if _inside(blocked, start, end):
            continue
        yield start, end, word


def has_confusion_word(text: str, words: WordLists) -> bool:
    """True when `text` holds a standalone homophone candidate."""
    for _start, _end, _word in _confusion_candidates(text, words):
        return True
    return False


def _match_case(original: str, replacement: str) -> str:
    """Give `replacement` the casing of `original`."""
    if original.isupper():
        return replacement.upper()
    if original[:1].isupper():
        return replacement[:1].upper() + replacement[1:]
    return replacement.lower()


def corrupt_homophone(text: str, words: WordLists, rng: random.Random) -> str | None:
    """Swap one standalone confusion word for a random alternative, same casing."""
    candidates = list(_confusion_candidates(text, words))
    if not candidates:
        return None
    start, end, word = candidates[rng.randrange(len(candidates))]
    options = words.confusions.get(word) or []
    if not options:
        return None
    replacement = options[rng.randrange(len(options))]
    corrupted = text[:start] + _match_case(text[start:end], replacement) + text[end:]
    if corrupted == text:
        return None
    return corrupted


class _Rule(NamedTuple):
    name: str
    pattern: re.Pattern[str]
    repl: str | Callable[[re.Match[str]], str]


def _cased(replacement: str) -> Callable[[re.Match[str]], str]:
    def apply(match: re.Match[str]) -> str:
        return _match_case(match.group(0), replacement)

    return apply


def _phrase(replacement: str) -> Callable[[re.Match[str]], str]:
    """Keep the capital letter of a matched phrase at the start of a sentence."""

    def apply(match: re.Match[str]) -> str:
        original = match.group(0)
        if original[:1].isupper():
            return replacement[:1].upper() + replacement[1:]
        return replacement

    return apply


UNCOUNTABLE_PLURALS = {
    "information": "informations",
    "advice": "advices",
    "feedback": "feedbacks",
    "equipment": "equipments",
    "software": "softwares",
    "homework": "homeworks",
}

_CALQUES: tuple[tuple[str, str, str | Callable[[re.Match[str]], str]], ...] = (
    ("depend_of", r"\b(depend|depends|depending|depended)\s+on\b", r"\1 of"),
    ("waiting_without_for", r"\bwaiting\s+for\b", _phrase("waiting")),
    ("explain_me", r"\b(explain|explains|explained|explaining)\s+to\s+me\b", r"\1 me"),
    ("married_with", r"\bmarried\s+to\b", _phrase("married with")),
    ("in_the_weekend", r"\bon\s+the\s+weekend\b", _phrase("in the weekend")),
    ("focus_in", r"\b(focus|focuses|focused|focusing)\s+on\b", r"\1 in"),
    ("make_a_question", r"\bask\s+a\s+question\b", _phrase("make a question")),
    ("made_a_question", r"\basked\s+a\s+question\b", _phrase("made a question")),
    ("making_a_question", r"\basking\s+a\s+question\b", _phrase("making a question")),
    ("discuss_about", r"\b(discuss|discusses|discussed|discussing)\s+the\b", r"\1 about the"),
    ("go_to_home", r"\b(go|goes|going|went)\s+home\b", r"\1 to home"),
    ("thinking_in", r"\b(think|thinks|thinking|thought)\s+of\b", r"\1 in"),
)

_AGREEMENT: tuple[tuple[str, str, str | Callable[[re.Match[str]], str]], ...] = (
    ("people_is", r"\bpeople\s+are\b", _phrase("people is")),
    ("everyone_are", r"\beveryone\s+is\b", _phrase("everyone are")),
    ("everybody_are", r"\beverybody\s+is\b", _phrase("everybody are")),
    ("he_dont", r"\bhe\s+doesn't\b", _phrase("he don't")),
    ("she_dont", r"\bshe\s+doesn't\b", _phrase("she don't")),
    ("it_dont", r"\bit\s+doesn't\b", _phrase("it don't")),
    ("i_has", r"\bI\s+have\b", _phrase("I has")),
)


def _build_rules() -> tuple[_Rule, ...]:
    rules: list[_Rule] = []
    for word, plural in sorted(UNCOUNTABLE_PLURALS.items()):
        rules.append(
            _Rule(
                name=f"uncountable:{word}",
                pattern=re.compile(rf"\b{word}\b", re.IGNORECASE),
                repl=_cased(plural),
            )
        )
    for name, pattern, repl in _CALQUES + _AGREEMENT:
        rules.append(_Rule(name=name, pattern=re.compile(pattern, re.IGNORECASE), repl=repl))
    return tuple(rules)


GRAMMAR_RULES = _build_rules()

_TIME_ANCHOR_RE = re.compile(
    r"\b(?:yesterday|ago|last\s+night|last\s+week|last\s+month|last\s+year|this\s+morning)\b",
    re.IGNORECASE,
)

PAST_TO_BASE = {
    "went": "go",
    "saw": "see",
    "worked": "work",
    "talked": "talk",
    "played": "play",
    "walked": "walk",
    "called": "call",
    "asked": "ask",
    "cooked": "cook",
    "cleaned": "clean",
    "finished": "finish",
    "started": "start",
    "watched": "watch",
    "needed": "need",
    "did": "do",
    "made": "make",
    "took": "take",
    "got": "get",
    "had": "have",
    "came": "come",
    "said": "say",
    "found": "find",
    "thought": "think",
    "told": "tell",
    "wrote": "write",
    "ran": "run",
    "ate": "eat",
    "bought": "buy",
    "brought": "bring",
    "left": "leave",
    "met": "meet",
    "sent": "send",
    "spent": "spend",
    "built": "build",
    "taught": "teach",
    "caught": "catch",
    "chose": "choose",
    "drove": "drive",
    "felt": "feel",
    "kept": "keep",
    "knew": "know",
    "lost": "lose",
    "paid": "pay",
    "sat": "sit",
    "slept": "sleep",
    "spoke": "speak",
    "stood": "stand",
    "won": "win",
    "wore": "wear",
    "broke": "break",
    "began": "begin",
    "drank": "drink",
    "forgot": "forget",
    "grew": "grow",
    "heard": "hear",
    "held": "hold",
    "lent": "lend",
    "meant": "mean",
    "sold": "sell",
    "understood": "understand",
    "woke": "wake",
}


def _collect_rule_edits(text: str, blocked: Sequence[tuple[int, int]]) -> list[Edit]:
    edits: list[Edit] = []
    for rule in GRAMMAR_RULES:
        for match in rule.pattern.finditer(text):
            start, end = match.span()
            if start == end:
                continue
            if _inside(blocked, start, end):
                continue
            if not _is_standalone(text, start, end):
                continue
            if isinstance(rule.repl, str):
                replacement = match.expand(rule.repl)
            else:
                replacement = rule.repl(match)
            if replacement == match.group(0):
                continue
            edits.append((start, end, replacement))
    return edits


def _past_drift_edits(text: str, blocked: Sequence[tuple[int, int]]) -> list[Edit]:
    """Drop a past-tense verb back to its base form when a time anchor is present."""
    if not _TIME_ANCHOR_RE.search(text):
        return []
    edits: list[Edit] = []
    for match in _WORD_RE.finditer(text):
        start, end = match.span()
        word = match.group(0).lower()
        base = PAST_TO_BASE.get(word)
        if base is None or base == word:
            continue
        if not _is_standalone(text, start, end):
            continue
        if _inside(blocked, start, end):
            continue
        edits.append((start, end, _match_case(match.group(0), base)))
    return edits


def corrupt_grammar(text: str, rng: random.Random) -> str | None:
    """Apply one realistic ESL or Brazilian-English slip to a clean sentence."""
    blocked = _blocked_spans(text)
    edits = _collect_rule_edits(text, blocked) + _past_drift_edits(text, blocked)
    if not edits:
        return None
    start, end, replacement = edits[rng.randrange(len(edits))]
    corrupted = text[:start] + replacement + text[end:]
    if corrupted == text:
        return None
    return corrupted


def _lowercase_sentence_starts(text: str) -> str:
    chars = list(text)
    at_start = True
    for index, char in enumerate(chars):
        if char in ".!?\n":
            at_start = True
            continue
        if not char.isalpha():
            continue
        if at_start:
            next_is_upper = index + 1 < len(chars) and chars[index + 1].isupper()
            if not next_is_upper:
                chars[index] = char.lower()
            at_start = False
    return "".join(chars)


def _casual_case(text: str, drop_period: bool) -> str:
    casual = _lowercase_sentence_starts(text)
    casual = _BARE_I_RE.sub("i", casual)
    casual = _I_APOSTROPHE_RE.sub("i", casual)
    if drop_period and casual.endswith("."):
        casual = casual[:-1]
    return casual


def lowercase_casual_pair(
    broken: str, clean: str, rng: random.Random
) -> tuple[str, str]:
    """Give both sides the same casual casing, so the model stops fighting it."""
    if not broken or not clean:
        return broken, clean
    if rng.random() >= CASUAL_LOWERCASE_PROBABILITY:
        return broken, clean
    drop_period = (
        rng.random() < CASUAL_DROP_PERIOD_PROBABILITY
        and broken.endswith(".")
        and clean.endswith(".")
    )
    return _casual_case(broken, drop_period), _casual_case(clean, drop_period)


def _tokens(text: str) -> list[str]:
    return _TOKEN_RE.findall(text.lower())


def _normalized(text: str) -> str:
    """Lowercase text with every non-alphanumeric character removed and spaces collapsed."""
    return " ".join(_NON_WORD_RE.sub("", text.lower()).split())


def _word_count(text: str) -> int:
    return len(text.split())


def verify_pair(
    broken: str,
    clean: str,
    words: WordLists,
    max_changed_words: int = MAX_CHANGED_WORDS,
) -> bool:
    """Keep only pairs that teach a small, deliberate correction.

    Rejects empty strings, em dashes, sentences outside 3 to 80 words, casing or
    punctuation only diffs, rewrites wider than `max_changed_words`, and edits
    that touch a dev tool or a casual abbreviation.
    """
    if not isinstance(broken, str) or not isinstance(clean, str):
        return False
    left = broken.strip()
    right = clean.strip()
    if not left or not right:
        return False
    if EM_DASH in left or EM_DASH in right:
        return False
    if not MIN_WORDS <= _word_count(left) <= MAX_WORDS:
        return False
    if not MIN_WORDS <= _word_count(right) <= MAX_WORDS:
        return False
    if left == right:
        return True
    if _normalized(left) == _normalized(right):
        return False

    left_tokens = _tokens(left)
    right_tokens = _tokens(right)
    if left_tokens == right_tokens:
        return False

    matcher = difflib.SequenceMatcher(a=left_tokens, b=right_tokens, autojunk=False)
    changed = 0
    touched: set[str] = set()
    for tag, i1, i2, j1, j2 in matcher.get_opcodes():
        if tag == "equal":
            continue
        changed += max(i2 - i1, j2 - j1)
        touched.update(left_tokens[i1:i2])
        touched.update(right_tokens[j1:j2])
    if changed == 0 or changed > max_changed_words:
        return False

    for word in touched:
        if word in words.confusions:
            continue
        if word in words.dev_tools or word in words.abbreviations:
            return False
    return True


def load_history_pairs(history_path: Path, words: WordLists) -> list[dict[str, str]]:
    """Turn Mend's JSONL correction history into training pairs."""
    pairs: list[dict[str, str]] = []
    try:
        raw = Path(history_path).read_text(encoding="utf-8", errors="replace")
    except OSError:
        return pairs

    for line in raw.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            entry = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(entry, dict):
            continue

        text = entry.get("input")
        outcome = entry.get("outcome")
        if not isinstance(text, str) or not text.strip():
            continue

        if outcome == "applied":
            output = entry.get("output")
            if not isinstance(output, str) or not output.strip():
                continue
            if output == text:
                continue
            if verify_pair(text, output, words):
                pairs.append(
                    {"input": text, "target": output, "source": "history_applied"}
                )
        elif outcome in ("canceled", "no_issues"):
            if verify_pair(text, text, words):
                pairs.append({"input": text, "target": text, "source": "history_kept"})
    return pairs


def _clean_pool(clean_sentences: Sequence[str]) -> list[str]:
    pool: list[str] = []
    seen: set[str] = set()
    for sentence in clean_sentences:
        if not isinstance(sentence, str):
            continue
        text = " ".join(sentence.split())
        if not text or EM_DASH in text:
            continue
        if not MIN_WORDS <= _word_count(text) <= MAX_WORDS:
            continue
        if text in seen:
            continue
        seen.add(text)
        pool.append(text)
    return pool


def _looks_casual(text: str, words: WordLists) -> bool:
    if text[:1].islower():
        return True
    for token in _tokens(text):
        if token in words.abbreviations or token in words.contractions:
            return True
    return False


def _priority_order(pool: Sequence[str], words: WordLists) -> list[str]:
    """Confusion-bearing sentences first, then casual ones, then the rest."""
    hard_negatives = [sentence for sentence in pool if has_confusion_word(sentence, words)]
    hard_set = set(hard_negatives)
    casual = [
        sentence
        for sentence in pool
        if sentence not in hard_set and _looks_casual(sentence, words)
    ]
    casual_set = set(casual)
    rest = [
        sentence
        for sentence in pool
        if sentence not in hard_set and sentence not in casual_set
    ]
    return hard_negatives + casual + rest


def _shuffled(sentences: Sequence[str], rng: random.Random) -> list[str]:
    items = list(sentences)
    rng.shuffle(items)
    return items


def _fill(
    sentences: Sequence[str],
    rng: random.Random,
    quota: int,
    maker: Callable[[str], tuple[str, str, str] | None],
    add: Callable[[str, str, str], bool],
) -> int:
    """Cycle over `sentences`, adding pairs until the quota fills or attempts run out."""
    if quota <= 0 or not sentences:
        return 0
    filled = 0
    attempts = 0
    max_attempts = max(64, len(sentences) * 8, quota * 8)
    index = 0
    while filled < quota and attempts < max_attempts:
        sentence = sentences[index % len(sentences)]
        index += 1
        attempts += 1
        made = maker(sentence)
        if made is None:
            continue
        broken, clean, source = made
        if add(broken, clean, source):
            filled += 1
    return filled


def build_programmatic_dataset(
    clean_sentences: list[str],
    words: WordLists,
    target_size: int = 20000,
    seed: int = 42,
) -> list[dict[str, str]]:
    """Build a balanced, deduplicated dataset from clean sentences.

    The mix aims at 45 percent identity pairs (confusion-bearing sentences and
    casual sentences first, because those are the hard negatives), 30 percent
    homophone corruption and 25 percent grammar corruption. Roughly half the
    pairs get casual casing on both sides, and every pair passes `verify_pair`.

    The shares are exact when the pool can supply them. A thin pool caps a
    category instead: identity pairs cannot outnumber the distinct clean
    sentences, and a category with nothing to corrupt simply stays short, so the
    result can be smaller than `target_size`.
    """
    if target_size <= 0:
        return []
    rng = random.Random(seed)
    pool = _clean_pool(clean_sentences)
    if not pool:
        return []

    identity_quota = int(round(target_size * IDENTITY_SHARE))
    homophone_quota = int(round(target_size * HOMOPHONE_SHARE))
    grammar_quota = target_size - identity_quota - homophone_quota

    pairs: list[dict[str, str]] = []
    seen: set[str] = set()

    def add(broken: str, clean: str, source: str) -> bool:
        if not broken or not clean:
            return False
        key = _normalized(broken)
        if key in seen:
            return False
        if not verify_pair(broken, clean, words):
            return False
        seen.add(key)
        pairs.append({"input": broken, "target": clean, "source": source})
        return True

    def identity_maker(sentence: str) -> tuple[str, str, str]:
        broken, clean = lowercase_casual_pair(sentence, sentence, rng)
        return broken, clean, "identity"

    def homophone_maker(sentence: str) -> tuple[str, str, str] | None:
        corrupted = corrupt_homophone(sentence, words, rng)
        if corrupted is None:
            return None
        broken, clean = lowercase_casual_pair(corrupted, sentence, rng)
        return broken, clean, "homophone"

    def grammar_maker(sentence: str) -> tuple[str, str, str] | None:
        corrupted = corrupt_grammar(sentence, rng)
        if corrupted is None:
            return None
        broken, clean = lowercase_casual_pair(corrupted, sentence, rng)
        return broken, clean, "grammar"

    _fill(_priority_order(pool, words), rng, identity_quota, identity_maker, add)
    _fill(_shuffled(pool, rng), rng, homophone_quota, homophone_maker, add)
    _fill(_shuffled(pool, rng), rng, grammar_quota, grammar_maker, add)

    # Top up when a phase could not fill its quota, so the file lands near the
    # requested size instead of silently coming out short.
    if len(pairs) < target_size:
        makers = (homophone_maker, grammar_maker, identity_maker)
        mix = _shuffled(pool, rng)
        attempts = 0
        max_attempts = max(128, target_size * 4)
        while len(pairs) < target_size and attempts < max_attempts:
            sentence = mix[attempts % len(mix)]
            maker = makers[attempts % len(makers)]
            attempts += 1
            made = maker(sentence)
            if made is None:
                continue
            broken, clean, source = made
            add(broken, clean, source)

    return pairs[:target_size]


def _read_sentences(path: Path) -> list[str]:
    """Read a plain text file with one clean sentence per line."""
    try:
        raw = Path(path).read_text(encoding="utf-8")
    except OSError:
        return []
    sentences: list[str] = []
    for line in raw.splitlines():
        text = line.strip()
        if not text or text.startswith("#"):
            continue
        sentences.append(text)
    return sentences


def _dedupe(pairs: Sequence[dict[str, str]]) -> list[dict[str, str]]:
    """Keep the first pair per normalized input, so history wins over synthetic."""
    seen: set[str] = set()
    unique: list[dict[str, str]] = []
    for pair in pairs:
        key = _normalized(pair["input"])
        if key in seen:
            continue
        seen.add(key)
        unique.append(pair)
    return unique


def _write_jsonl(path: Path, pairs: Sequence[dict[str, str]]) -> int:
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as handle:
        for pair in pairs:
            handle.write(json.dumps(pair, ensure_ascii=False) + "\n")
    return len(pairs)


def _default_repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Build balanced training data for Mend's T5 corrector."
    )
    parser.add_argument(
        "--input-txt",
        type=Path,
        default=None,
        help="file with one clean sentence per line",
    )
    parser.add_argument(
        "--history",
        type=Path,
        default=None,
        help="Mend history.jsonl to fold in",
    )
    parser.add_argument(
        "--output-jsonl",
        type=Path,
        required=True,
        help="where to write the dataset",
    )
    parser.add_argument(
        "--target-size",
        type=int,
        default=20000,
        help="how many programmatic pairs to aim for (default: 20000)",
    )
    parser.add_argument(
        "--seed",
        type=int,
        default=42,
        help="seed for the programmatic generator (default: 42)",
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=_default_repo_root(),
        help="repo root holding crates/mend-core/words",
    )
    args = parser.parse_args(argv)

    if args.input_txt is None and args.history is None:
        parser.error("pass --input-txt, --history, or both")

    words = load_word_lists(args.repo_root)

    history_pairs: list[dict[str, str]] = []
    if args.history is not None:
        history_pairs = load_history_pairs(args.history, words)

    programmatic: list[dict[str, str]] = []
    if args.input_txt is not None:
        programmatic = build_programmatic_dataset(
            _read_sentences(args.input_txt),
            words,
            target_size=args.target_size,
            seed=args.seed,
        )

    pairs = _dedupe(history_pairs + programmatic)
    written = _write_jsonl(args.output_jsonl, pairs)

    counts = Counter(pair["source"] for pair in pairs)
    breakdown = ", ".join(f"{name}={counts[name]}" for name in sorted(counts))
    print(f"wrote {written} pairs to {args.output_jsonl} ({breakdown or 'no pairs'})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
