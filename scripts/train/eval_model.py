"""Score Mend grammar models against the local eval corpus.

Two backends are available.

``cli``
    Runs ``mend check`` for every case with a chosen model and parses the
    reported issues, so the score reflects exactly what a user sees in the fix
    popup. Needs only the Python standard library and a built ``mend`` binary.

``onnx``
    Loads a seq2seq export (``encoder_model.onnx``, ``decoder_model.onnx`` and
    ``tokenizer.json``), greedily decodes every input, and compares the output
    against the expected sentence. Needs ``onnxruntime`` and ``tokenizers``,
    imported lazily and only when ``--onnx-dir`` is passed.

    A directory exported by ``scripts/train/colab/03_export_onnx.py`` carries two
    extras. ``mend_config.json`` holds the prompt, the gate threshold and whether
    a cache was exported, and is read automatically so the numbers match what
    the app would do. The encoder may also return ``needs_edit_logit``; when it
    does, a sentence scoring below the threshold is left untouched instead of
    being decoded, and the share of skipped sentences is reported, because
    skipping is exactly how the app avoids both the latency and the false
    positive. ``decoder_with_past_model.onnx``, when present, is used for a
    cached decode and the plain decoder is the fallback.

Suites are either the default Mend corpus or any number of held out JSONL files::

    python3 scripts/train/eval_model.py --onnx-dir build/gec-t5 \
        --jsonl-suite jfleg=data/eval_jfleg.jsonl \
        --jsonl-suite wi_locness=data/eval_wi_locness.jsonl

Each suite row is ``{"input": ..., "target": ...}``. ``--no-default-corpus``
drops the TOML corpus and scores the JSONL suites alone.

Scoring has two levels for an error case:

``exact``
    Applying the reported first suggestions, left to right and skipping
    overlaps, reproduces the expected sentence (case and spacing insensitive).

``caught``
    Every span the expected sentence actually changes has an issue whose popup
    offers a fix. A model can catch an error and still pick the wrong word,
    which is why the two numbers are reported separately.

A clean case (``input == expected``) passes when no issue is reported at all;
any issue there is a false positive.

Average and P95 milliseconds cover a whole process, so they compare models
within one build of the binary rather than a debug build against a release one.

Examples::

    python3 scripts/train/eval_model.py --models rules-only,distilbert-mlm
    python3 scripts/train/eval_model.py --model-dir ~/.local/share/mend/model
    python3 scripts/train/eval_model.py --onnx-dir build/gec-t5 --json-out out.json
"""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Sequence

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parents[1]
DEFAULT_CORPUS_DIR = REPO_ROOT / "crates" / "mend-core" / "tests" / "corpus"
DEFAULT_EXTRA_CASES = SCRIPT_DIR / "eval_cases.toml"
DEFAULT_PREFIX = "Fix grammatical errors in this sentence: "
MEND_CONFIG = "mend_config.json"
ENCODER_FILE = "encoder_model.onnx"
DECODER_FILE = "decoder_model.onnx"
DECODER_PAST_FILE = "decoder_with_past_model.onnx"
TOKENIZER_FILE = "tokenizer.json"
PRESENT = "present."
PAST = "past_key_values."

# Where a locally built binary is likely to be. Relative entries are resolved
# against the repository root, then ``shutil.which`` gets the last look.
MEND_CANDIDATES = (
    "/home/pedro/.cache/cargo-target/debug/mend",
    "target/debug/mend",
    "target/release/mend",
)

# Corpus file stem to category name. Anything not listed is derived from the
# stem by replacing dashes with underscores, so a new file needs no code change.
CATEGORY_BY_FILE = {
    "brazilian": "brazilian",
    "casual-english": "casual_clean",
    "known-bad": "known_bad",
}

# Model keys `mend check --model` accepts. An unknown key makes the CLI fall
# back to rules only without complaining, so the script rejects typos instead of
# reporting rules-only numbers under a different name.
KNOWN_MODELS = (
    "rules-only",
    "distilbert-mlm",
    "gec-t5-small",
    "gec-t5-small-fp32",
    "coedit-base",
    "coedit-large",
    "local-llm",
)

DEFAULT_TIMEOUT = 60.0


class EvalError(RuntimeError):
    """A failure the script reports to the user instead of a traceback."""


# --------------------------------------------------------------------------
# Corpus
# --------------------------------------------------------------------------


@dataclass(frozen=True)
class Case:
    """One sentence pair taken from the corpus or from a JSONL suite."""

    category: str
    input: str
    expected: str
    note: str = ""
    source: str = ""
    suite: str = ""

    @property
    def clean(self) -> bool:
        return normalize(self.input) == normalize(self.expected)


def category_for(filename: str) -> str:
    stem = Path(filename).stem
    return CATEGORY_BY_FILE.get(stem, stem.replace("-", "_"))


def _case_from_table(table: dict, category: str, source: str) -> Case | None:
    if not isinstance(table, dict):
        raise EvalError(f"{source}: every case must be a table")
    if table.get("brazilian") is False:
        return None
    text = table.get("input")
    if not isinstance(text, str):
        raise EvalError(f"{source}: a case is missing a string `input`")
    expected = table.get("expected")
    if expected is None:
        expected = text
    if not isinstance(expected, str):
        raise EvalError(f"{source}: `expected` must be a string")
    note = table.get("note", "")
    return Case(
        category=str(table.get("category", category)),
        input=text,
        expected=expected,
        note=note if isinstance(note, str) else str(note),
        source=source,
    )


def _read_cases(path: Path, category: str) -> list[Case]:
    try:
        with path.open("rb") as handle:
            document = tomllib.load(handle)
    except tomllib.TOMLDecodeError as error:
        raise EvalError(f"{path}: {error}") from error
    except OSError as error:
        raise EvalError(f"{path}: {error}") from error
    tables = document.get("case", document.get("cases", []))
    if isinstance(tables, dict):
        tables = [tables]
    if not isinstance(tables, list):
        raise EvalError(f"{path}: `case` must be an array of tables")
    cases = []
    for table in tables:
        case = _case_from_table(table, category, str(path))
        if case is not None:
            cases.append(case)
    return cases


def load_cases(
    corpus_dir: Path | str = DEFAULT_CORPUS_DIR,
    extra: Path | str | None = DEFAULT_EXTRA_CASES,
) -> list[Case]:
    """Read the Rust test corpus plus the optional training eval file.

    Cases pinned with ``brazilian = false`` are skipped: they only make sense
    with the Brazilian rule pack switched off, which this benchmark does not
    exercise. A missing corpus directory or extra file is not an error.
    """

    cases: list[Case] = []
    directory = Path(corpus_dir)
    if directory.is_dir():
        for path in sorted(directory.glob("*.toml")):
            cases.extend(_read_cases(path, category_for(path.name)))
    if extra is not None:
        extra_path = Path(extra)
        if extra_path.is_file():
            cases.extend(_read_cases(extra_path, "training"))
    return cases


# --------------------------------------------------------------------------
# JSONL suites
# --------------------------------------------------------------------------


def parse_suite_spec(raw: str) -> tuple[str, Path]:
    """Split one ``--jsonl-suite NAME=PATH`` value."""

    name, separator, path = raw.partition("=")
    if not separator:
        raise EvalError(f"--jsonl-suite needs NAME=PATH, got {raw!r}")
    clean_name = name.strip()
    clean_path = path.strip()
    if not clean_name or not clean_path:
        raise EvalError(f"--jsonl-suite needs NAME=PATH, got {raw!r}")
    return clean_name, Path(clean_path).expanduser()


def load_jsonl_suite(name: str, path: Path | str) -> list[Case]:
    """Read a held out eval file: one JSON object per line.

    A row holds ``input`` and usually ``target``. ``is_clean`` is ignored here,
    because whether a case is clean follows from the two sentences and a file
    that disagrees would only make the scoring dishonest.
    """

    location = Path(path).expanduser()
    try:
        raw = location.read_text(encoding="utf-8")
    except OSError as error:
        raise EvalError(f"{location}: {error}") from error
    cases: list[Case] = []
    for number, line in enumerate(raw.splitlines(), start=1):
        if not line.strip():
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError as error:
            raise EvalError(f"{location}:{number}: {error}") from error
        if not isinstance(row, dict):
            raise EvalError(f"{location}:{number}: every line must be a JSON object")
        text = row.get("input")
        if not isinstance(text, str) or not text.strip():
            raise EvalError(f"{location}:{number}: missing a string `input`")
        expected = row.get("target")
        if expected is None:
            expected = text
        if not isinstance(expected, str):
            raise EvalError(f"{location}:{number}: `target` must be a string")
        cases.append(
            Case(
                category=name,
                input=text,
                expected=expected,
                note="",
                source=str(location),
                suite=name,
            )
        )
    if not cases:
        raise EvalError(f"{location}: no cases in the suite")
    return cases


def load_suites(specs: Sequence[str]) -> tuple[list[Case], list[str]]:
    """Read every ``NAME=PATH`` suite and return the cases plus the names."""

    cases: list[Case] = []
    names: list[str] = []
    for spec in specs:
        name, path = parse_suite_spec(spec)
        cases.extend(load_jsonl_suite(name, path))
        names.append(name)
    return cases, names


# --------------------------------------------------------------------------
# Parsing `mend check` output
# --------------------------------------------------------------------------

_ESCAPES = {
    "n": "\n",
    "t": "\t",
    "r": "\r",
    "0": "\0",
    "\\": "\\",
    '"': '"',
    "'": "'",
}

_ISSUE_HEAD = re.compile(
    r"^(?P<line>\d+):(?P<col>\d+) (?P<kind>[A-Za-z]+)\[(?P<rule>[^\]]*)\] "
)

# The rule name can contain anything but a closing bracket, and the message is
# wrapped in parentheses after two spaces.
_MESSAGE_SEPARATOR = "  ("


@dataclass
class Issue:
    """One issue as reported by ``mend check``, with resolved offsets."""

    line: int
    col: int
    kind: str
    rule: str
    original: str
    suggestions: list[str] = field(default_factory=list)
    message: str = ""
    start: int = -1
    end: int = -1

    def describe(self) -> str:
        fixes = ", ".join(render_suggestion(s) for s in self.suggestions)
        head = f'{self.line}:{self.col} {self.kind}[{self.rule}] "{self.original}"'
        if fixes:
            head = f"{head} -> {fixes}"
        return f"{head}  ({self.message})" if self.message else head


def render_suggestion(suggestion: str) -> str:
    return suggestion if suggestion else "(remove)"


def split_suggestions(text: str) -> list[str]:
    """Split the ``-> a, b, c`` part of an issue line.

    The CLI joins suggestions with ``", "`` and never escapes them, so a
    suggestion that itself ends with a comma and a space is ambiguous. A
    trailing ``", "`` is read back as part of the last suggestion, which is
    what the punctuation rules produce (``"," -> ", "``).
    """

    if not text:
        return []
    parts = text.split(", ")
    if len(parts) > 1 and parts[-1] == "":
        parts = parts[:-1]
        parts[-1] = f"{parts[-1]}, "
    return parts


def parse_rust_debug_string(text: str, start: int = 0) -> tuple[str, int]:
    """Read a Rust ``{:?}`` string literal starting at ``start``.

    Returns the decoded value and the index just past the closing quote.
    """

    if start >= len(text) or text[start] != '"':
        raise ValueError(f"expected a quoted string at offset {start}")
    out: list[str] = []
    index = start + 1
    while index < len(text):
        char = text[index]
        if char == "\\":
            index += 1
            if index >= len(text):
                raise ValueError("truncated escape sequence")
            escape = text[index]
            if escape == "u":
                close = text.find("}", index)
                if index + 1 >= len(text) or text[index + 1] != "{" or close < 0:
                    raise ValueError("malformed \\u escape")
                out.append(chr(int(text[index + 2 : close], 16)))
                index = close + 1
                continue
            out.append(_ESCAPES.get(escape, escape))
            index += 1
            continue
        if char == '"':
            return "".join(out), index + 1
        out.append(char)
        index += 1
    raise ValueError("unterminated string literal")


def parse_issue_line(line: str) -> Issue | None:
    """Parse one line of ``mend check`` output.

    The CLI prints, for example::

        1:4 WordChoice[Context] "died" -> dyed  (Did you mean "dyed"?)
        1:18 Punctuation[CommaFixes] " " -> (remove)  (Don't use a space ...)
        1:5 Typo[The] "" -> in  (Insert `in` here.)

    Returns ``None`` for anything that is not an issue line, including the
    ``mend:`` notes the CLI writes to stdout by accident.
    """

    match = _ISSUE_HEAD.match(line)
    if match is None:
        return None
    try:
        original, position = parse_rust_debug_string(line, match.end())
    except ValueError:
        return None
    rest = line[position:]
    suggestions: list[str] = []
    message = ""
    separator = rest.find(_MESSAGE_SEPARATOR)
    if separator >= 0 and rest.endswith(")"):
        message = rest[separator + len(_MESSAGE_SEPARATOR) : -1]
        rest = rest[:separator]
    if rest.startswith(" -> "):
        suggestions = [
            "" if part == "(remove)" else part
            for part in split_suggestions(rest[len(" -> ") :])
        ]
    elif rest.strip():
        return None
    return Issue(
        line=int(match.group("line")),
        col=int(match.group("col")),
        kind=match.group("kind"),
        rule=match.group("rule"),
        original=original,
        suggestions=suggestions,
        message=message,
    )


def parse_issue_output(stdout: str) -> list[Issue]:
    issues = []
    for line in stdout.splitlines():
        issue = parse_issue_line(line)
        if issue is not None:
            issues.append(issue)
    return issues


def unresolved_lines(stdout: str) -> list[str]:
    """Lines that look like issues but did not parse, for honest reporting."""

    leftovers = []
    for line in stdout.splitlines():
        if not line.strip() or parse_issue_line(line) is not None:
            continue
        if re.match(r"^\d+:\d+ ", line):
            leftovers.append(line)
    return leftovers


# --------------------------------------------------------------------------
# Offsets, reconstruction and scoring
# --------------------------------------------------------------------------


def line_starts(text: str) -> list[int]:
    starts = [0]
    for index, char in enumerate(text):
        if char == "\n":
            starts.append(index + 1)
    return starts


def resolve_offsets(text: str, issues: Sequence[Issue]) -> list[Issue]:
    """Fill in ``start`` and ``end`` for each issue.

    ``mend check`` reports a one-based line and a one-based column counted in
    characters, and ``original`` is exactly the text at that span, so the end
    offset is the start plus the length of ``original``.
    """

    starts = line_starts(text)
    for issue in issues:
        if issue.line < 1 or issue.line > len(starts):
            issue.start = issue.end = 0
            continue
        begin = starts[issue.line - 1] + issue.col - 1
        issue.start = begin
        issue.end = begin + len(issue.original)
    return list(issues)


def apply_issues(text: str, issues: Sequence[Issue]) -> str:
    """Apply the first suggestion of each issue, skipping overlapping ones."""

    pieces: list[str] = []
    cursor = 0
    last_end = 0
    for issue in sorted(issues, key=lambda item: (item.start, item.end)):
        if issue.start < 0 or issue.start < last_end:
            continue
        replacement = issue.suggestions[0] if issue.suggestions else issue.original
        pieces.append(text[cursor : issue.start])
        pieces.append(replacement)
        cursor = issue.start + len(issue.original)
        last_end = max(issue.end, cursor)
    pieces.append(text[cursor:])
    return "".join(pieces)


def normalize(text: str) -> str:
    return " ".join(text.split()).casefold()


def diff_tokens(text: str) -> list[tuple[str, int, int]]:
    """Split into words, punctuation runs and whitespace runs with offsets."""

    return [
        (match.group(), match.start(), match.end())
        for match in re.finditer(r"\s+|[^\s\w]+|\w+", text)
    ]


def changed_spans(source: str, target: str) -> list[tuple[int, int]]:
    """Character spans of ``source`` that the edit to ``target`` touches.

    Whitespace runs are tokens too, so a missing space counts as a changed
    span instead of disappearing into the token gap.
    """

    from difflib import SequenceMatcher

    source_tokens = diff_tokens(source)
    target_tokens = diff_tokens(target)
    matcher = SequenceMatcher(
        a=[token for token, _, _ in source_tokens],
        b=[token for token, _, _ in target_tokens],
        autojunk=False,
    )
    spans: list[tuple[int, int]] = []
    for tag, first, last, _, _ in matcher.get_opcodes():
        if tag == "equal":
            continue
        if first < last:
            spans.append((source_tokens[first][1], source_tokens[last - 1][2]))
        else:
            position = source_tokens[first][1] if first < len(source_tokens) else len(source)
            spans.append((position, position))
    return spans


def span_touched(span: tuple[int, int], issues: Sequence[Issue]) -> bool:
    start, end = span
    for issue in issues:
        if not issue.suggestions or issue.start < 0:
            continue
        if start == end:
            if issue.start <= start <= issue.end:
                return True
        elif issue.start < end and start < issue.end:
            return True
    return False


@dataclass
class CaseOutcome:
    category: str
    text: str
    expected: str
    clean: bool
    exact: bool
    caught: bool
    false_positive: bool
    elapsed_ms: float
    issues: list[Issue] = field(default_factory=list)
    reconstructed: str = ""
    note: str = ""
    suite: str = ""


def score_case(
    case: Case,
    issues: Sequence[Issue],
    text: str | None = None,
    elapsed_ms: float = 0.0,
) -> CaseOutcome:
    """Score one case against the issues a model reported for it."""

    source = case.input if text is None else text
    resolved = resolve_offsets(source, issues)
    if case.clean:
        false_positive = bool(resolved)
        return CaseOutcome(
            category=case.category,
            text=case.input,
            expected=case.expected,
            clean=True,
            exact=not false_positive,
            caught=not false_positive,
            false_positive=false_positive,
            elapsed_ms=elapsed_ms,
            issues=list(resolved),
            reconstructed=apply_issues(source, resolved),
            note=case.note,
            suite=case.suite,
        )
    reconstructed = apply_issues(source, resolved)
    exact = normalize(reconstructed) == normalize(case.expected)
    spans = changed_spans(case.input, case.expected)
    if spans:
        caught = all(span_touched(span, resolved) for span in spans)
    else:
        caught = exact
    return CaseOutcome(
        category=case.category,
        text=case.input,
        expected=case.expected,
        clean=False,
        exact=exact,
        caught=caught,
        false_positive=False,
        elapsed_ms=elapsed_ms,
        issues=list(resolved),
        reconstructed=reconstructed,
        note=case.note,
        suite=case.suite,
    )


def issues_from_edit(source: str, target: str, message: str = "model output") -> list[Issue]:
    """Turn a rewritten sentence into the issues that would explain it.

    A seq2seq model returns text, not a popup, so the diff is expressed as
    issues. That lets both backends share one scoring path.
    """

    from difflib import SequenceMatcher

    source_tokens = diff_tokens(source)
    target_tokens = diff_tokens(target)
    matcher = SequenceMatcher(
        a=[token for token, _, _ in source_tokens],
        b=[token for token, _, _ in target_tokens],
        autojunk=False,
    )

    def target_text(first: int, last: int) -> str:
        if first >= last:
            return ""
        begin = target_tokens[first][1]
        end = target_tokens[last - 1][2]
        return target[begin:end]

    issues: list[Issue] = []
    for tag, first, last, other_first, other_last in matcher.get_opcodes():
        if tag == "equal":
            continue
        if first < last:
            start = source_tokens[first][1]
            end = source_tokens[last - 1][2]
        else:
            position = source_tokens[first][1] if first < len(source_tokens) else len(source)
            start = end = position
        issues.append(
            Issue(
                line=1,
                col=start + 1,
                kind="Model",
                rule="Seq2Seq",
                original=source[start:end],
                suggestions=[target_text(other_first, other_last)],
                message=message,
                start=start,
                end=end,
            )
        )
    return issues


# --------------------------------------------------------------------------
# Metrics
# --------------------------------------------------------------------------


def percentile(values: Sequence[float], fraction: float) -> float:
    """Nearest-rank percentile, so small samples still give a real number."""

    if not values:
        return 0.0
    ordered = sorted(values)
    index = math.ceil(fraction * len(ordered)) - 1
    return ordered[min(max(index, 0), len(ordered) - 1)]


def _pct(part: int, whole: int) -> float | None:
    return None if whole == 0 else 100.0 * part / whole


def summarize(outcomes: Sequence[CaseOutcome]) -> dict:
    error_cases = [outcome for outcome in outcomes if not outcome.clean]
    clean_cases = [outcome for outcome in outcomes if outcome.clean]
    timings = [outcome.elapsed_ms for outcome in outcomes]
    caught = sum(1 for outcome in error_cases if outcome.caught)
    exact = sum(1 for outcome in error_cases if outcome.exact)
    partial = sum(
        1
        for outcome in error_cases
        if not outcome.caught and any(
            span_touched(span, outcome.issues)
            for span in changed_spans(outcome.text, outcome.expected)
        )
    )
    false_positives = sum(1 for outcome in clean_cases if outcome.false_positive)
    return {
        "cases": len(outcomes),
        "error_cases": len(error_cases),
        "clean_cases": len(clean_cases),
        "caught": caught,
        "exact": exact,
        "partial": partial,
        "false_positives": false_positives,
        "caught_pct": _pct(caught, len(error_cases)),
        "exact_pct": _pct(exact, len(error_cases)),
        "false_positive_pct": _pct(false_positives, len(clean_cases)),
        "avg_ms": statistics.fmean(timings) if timings else 0.0,
        "p95_ms": percentile(timings, 0.95),
    }


def summarize_categories(outcomes: Sequence[CaseOutcome]) -> list[dict]:
    groups: dict[str, list[CaseOutcome]] = {}
    for outcome in outcomes:
        groups.setdefault(outcome.category, []).append(outcome)
    rows = []
    for category in sorted(groups):
        entry = {"category": category}
        entry.update(summarize(groups[category]))
        rows.append(entry)
    return rows


# --------------------------------------------------------------------------
# CLI backend
# --------------------------------------------------------------------------


def find_mend_binary(explicit: str | Path | None = None) -> Path:
    """Find the ``mend`` binary to drive."""

    if explicit:
        path = Path(explicit).expanduser()
        if not path.is_file():
            raise EvalError(f"no mend binary at {path}")
        return path
    for candidate in MEND_CANDIDATES:
        path = Path(candidate)
        if not path.is_absolute():
            path = REPO_ROOT / path
        if path.is_file() and os.access(path, os.X_OK):
            return path
    found = shutil.which("mend")
    if found:
        return Path(found)
    raise EvalError("no mend binary found; build one or pass --mend-bin PATH")


def mend_environment() -> dict[str, str]:
    """Environment for a child ``mend`` process.

    ``NO_COLOR`` and ``TERM=dumb`` keep escape codes out of stdout even when
    the parent claims to be a terminal. ``LD_LIBRARY_PATH`` is dropped because
    a bundled ``libstdc++`` from another application makes the binary fail to
    start.
    """

    env = dict(os.environ)
    env["NO_COLOR"] = "1"
    env["TERM"] = "dumb"
    env.setdefault("LC_ALL", "C.UTF-8")
    env.setdefault("LANG", "C.UTF-8")
    env.pop("LD_LIBRARY_PATH", None)
    return env


def cli_command(
    binary: Path,
    words_file: Path,
    settings_file: Path,
    model: str | None = None,
    model_dir: str | Path | None = None,
) -> list[str]:
    command = [
        str(binary),
        "--words-file",
        str(words_file),
        "--settings-file",
        str(settings_file),
        "check",
    ]
    if model_dir is not None:
        command.extend(["--model-dir", str(model_dir)])
    elif model is not None:
        command.extend(["--model", model])
    return command


@dataclass
class CheckRun:
    issues: list[Issue]
    elapsed_ms: float
    stdout: str
    stderr: str
    returncode: int


def run_check(
    command: Sequence[str],
    text: str,
    timeout: float = DEFAULT_TIMEOUT,
    env: dict[str, str] | None = None,
) -> CheckRun:
    """Run one ``mend check`` with ``text`` on stdin."""

    started = time.perf_counter()
    try:
        completed = subprocess.run(
            list(command),
            input=text,
            capture_output=True,
            text=True,
            env=mend_environment() if env is None else env,
            timeout=timeout,
        )
    except subprocess.TimeoutExpired as error:
        raise EvalError(f"{' '.join(command)} timed out after {timeout}s") from error
    except OSError as error:
        raise EvalError(f"{command[0]}: {error}") from error
    elapsed_ms = (time.perf_counter() - started) * 1000.0
    if completed.returncode not in (0, 1):
        detail = completed.stderr.strip() or completed.stdout.strip() or "no output"
        raise EvalError(
            f"`mend check` exited {completed.returncode}: {detail.splitlines()[0]}"
        )
    return CheckRun(
        issues=parse_issue_output(completed.stdout),
        elapsed_ms=elapsed_ms,
        stdout=completed.stdout,
        stderr=completed.stderr,
        returncode=completed.returncode,
    )


def model_warning(stderr: str) -> str | None:
    """Pull the "model could not load" note out of stderr, if there is one."""

    for line in stderr.splitlines():
        lowered = line.lower()
        if "could not load" in lowered or "not installed" in lowered:
            return line.strip()
    return None


def evaluate_cli(
    cases: Sequence[Case],
    model: str | None,
    model_dir: str | Path | None = None,
    binary: str | Path | None = None,
    timeout: float = DEFAULT_TIMEOUT,
) -> tuple[list[CaseOutcome], str | None]:
    """Run every case through ``mend check`` and score the reported issues."""

    if model_dir is not None and not Path(model_dir).expanduser().is_dir():
        raise EvalError(f"no model directory at {model_dir}")
    executable = find_mend_binary(binary)
    outcomes: list[CaseOutcome] = []
    warning: str | None = None
    leftovers: list[str] = []
    with tempfile.TemporaryDirectory(prefix="mend-eval-") as workspace:
        words_file = Path(workspace) / "words.txt"
        settings_file = Path(workspace) / "settings.toml"
        words_file.write_text("", encoding="utf-8")
        settings_file.write_text("", encoding="utf-8")
        command = cli_command(executable, words_file, settings_file, model, model_dir)
        for case in cases:
            run = run_check(command, case.input, timeout=timeout)
            if warning is None:
                warning = model_warning(run.stderr)
            leftovers.extend(unresolved_lines(run.stdout))
            outcomes.append(score_case(case, run.issues, elapsed_ms=run.elapsed_ms))
    if leftovers:
        raise EvalError(
            "could not parse `mend check` output, first bad line: " + leftovers[0]
        )
    return outcomes, warning


# --------------------------------------------------------------------------
# ONNX backend
# --------------------------------------------------------------------------


def onnx_runtime_modules():
    try:
        import numpy as np
        import onnxruntime as ort
        from tokenizers import Tokenizer
    except ImportError as error:  # pragma: no cover - depends on the machine
        raise EvalError(
            "the ONNX backend needs onnxruntime, tokenizers and numpy; "
            "install them with `python3 -m pip install onnxruntime tokenizers numpy`"
        ) from error
    return np, ort, Tokenizer


@dataclass(frozen=True)
class OnnxSettings:
    """How a model directory asks to be run.

    ``gate_threshold`` is ``None`` when the export has no gate, or has one but
    was never calibrated, in which case every sentence is decoded.
    """

    prefix: str = DEFAULT_PREFIX
    gate_threshold: float | None = None
    use_kv_cache: bool = True


def load_mend_config(directory: Path | str) -> dict:
    """Read ``mend_config.json`` from a model directory, empty when absent."""

    path = Path(directory).expanduser() / MEND_CONFIG
    if not path.is_file():
        return {}
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise EvalError(f"{path}: {error}") from error
    if not isinstance(document, dict):
        raise EvalError(f"{path}: expected a JSON object")
    return document


def resolve_onnx_settings(
    directory: Path | str,
    prefix: str | None = None,
    gate_threshold: float | None = None,
    use_kv_cache: bool | None = None,
) -> OnnxSettings:
    """Merge the command line over `mend_config.json`, command line first."""

    config = load_mend_config(directory)
    if prefix is None:
        configured = config.get("prefix")
        if configured is not None and not isinstance(configured, str):
            raise EvalError(f"{directory}/{MEND_CONFIG}: `prefix` must be a string")
        prefix = configured if configured is not None else DEFAULT_PREFIX

    if gate_threshold is None:
        configured_threshold = config.get("gate_threshold")
        if configured_threshold is not None:
            try:
                gate_threshold = float(configured_threshold)
            except (TypeError, ValueError) as error:
                raise EvalError(
                    f"{directory}/{MEND_CONFIG}: `gate_threshold` must be a number"
                ) from error
    if gate_threshold is not None and not 0.0 <= gate_threshold <= 1.0:
        raise EvalError("the gate threshold must be between 0 and 1")

    if use_kv_cache is None:
        use_kv_cache = bool(config.get("use_kv_cache", True))
    return OnnxSettings(
        prefix=prefix, gate_threshold=gate_threshold, use_kv_cache=use_kv_cache
    )


def gate_probability(logit: float) -> float:
    """Sigmoid of one gate logit, without overflowing on large negatives."""

    value = float(logit)
    if value >= 0.0:
        return 1.0 / (1.0 + math.exp(-value))
    scaled = math.exp(value)
    return scaled / (1.0 + scaled)


def should_skip(probability: float | None, threshold: float | None) -> bool:
    """True when the gate says the sentence needs no edit at all."""

    if probability is None or threshold is None:
        return False
    return probability < threshold


def decoder_present_names(num_layers: int) -> list[str]:
    """Cache outputs of a step, in the order a T5 decoder writes them."""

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


def decoder_past_names(num_layers: int) -> list[str]:
    """Cache inputs of a step, one per entry of `decoder_present_names`."""

    return [
        name.replace(PRESENT, PAST) for name in decoder_present_names(num_layers)
    ]


def cached_layer_count(names: Sequence[str]) -> int:
    """How many layers a list of ``present.*`` or ``past_key_values.*`` covers."""

    layers = set()
    for name in names:
        if not (name.startswith(PRESENT) or name.startswith(PAST)):
            continue
        parts = name.split(".")
        if len(parts) >= 2 and parts[1].isdigit():
            layers.add(int(parts[1]))
    return 0 if not layers else max(layers) + 1


def past_from_present(present: dict, num_layers: int) -> dict:
    """Rename one step's cache outputs into the next step's cache inputs."""

    past: dict = {}
    for index in range(num_layers):
        for side in ("decoder", "encoder"):
            for kind in ("key", "value"):
                source = f"{PRESENT}{index}.{side}.{kind}"
                if source in present:
                    past[f"{PAST}{index}.{side}.{kind}"] = present[source]
    return past


def merge_past(previous: dict, present: dict, num_layers: int) -> dict:
    """Combine this step's cache with the parts that did not change.

    A cached decoder writes only the self attention entries, because the cross
    attention keys and values come from the encoder and stay valid for the whole
    decode, so they are carried over from the step that produced them.
    """

    merged: dict = {}
    for index in range(num_layers):
        for side in ("decoder", "encoder"):
            for kind in ("key", "value"):
                past_name = f"{PAST}{index}.{side}.{kind}"
                present_name = f"{PRESENT}{index}.{side}.{kind}"
                if present_name in present:
                    merged[past_name] = present[present_name]
                elif past_name in previous:
                    merged[past_name] = previous[past_name]
    return merged


def encoder_feeds(input_names: Sequence[str], input_ids, attention_mask) -> dict:
    """Map the arrays Mend knows onto whatever the encoder graph asks for."""

    feeds = {}
    for name in input_names:
        if name == "input_ids":
            feeds[name] = input_ids
        elif name == "attention_mask":
            feeds[name] = attention_mask
        else:  # pragma: no cover - depends on the export
            raise EvalError(f"unsupported encoder input `{name}`")
    return feeds


def step_feeds(
    input_names: Sequence[str],
    steps,
    attention_mask,
    hidden,
    past: dict | None = None,
) -> dict:
    """Map one decode step onto the inputs of a decoder graph."""

    feeds = {}
    for name in input_names:
        if name in ("input_ids", "decoder_input_ids"):
            feeds[name] = steps
        elif name in ("encoder_attention_mask", "attention_mask"):
            feeds[name] = attention_mask
        elif name in ("encoder_hidden_states", "last_hidden_state", "hidden_states"):
            feeds[name] = hidden
        elif name.startswith(PAST):
            if past is None or name not in past:
                raise EvalError(
                    f"the decoder asks for `{name}` but the previous step did not "
                    "produce it; export without a cache or re-export with one"
                )
            feeds[name] = past[name]
        else:  # pragma: no cover - depends on the export
            raise EvalError(f"unsupported decoder input `{name}`")
    return feeds


class OnnxSeq2Seq:
    """Greedy decoder for a T5 style ONNX export.

    Three optional behaviours, all driven by what the directory holds:

    * a gate: when the encoder returns ``needs_edit_logit`` and a threshold is
      known, a sentence below the threshold is returned untouched.
    * a cache: ``decoder_with_past_model.onnx`` decodes step 1 and later from the
      step 0 cache, which is linear in tokens instead of quadratic.
    * a plain decoder: ``decoder_model.onnx``, the fallback when no cache was
      exported.
    """

    def __init__(
        self,
        directory: Path | str,
        prefix: str = DEFAULT_PREFIX,
        max_new_tokens: int = 64,
        gate_threshold: float | None = None,
        use_kv_cache: bool = True,
    ):
        self.directory = Path(directory).expanduser()
        self.prefix = prefix
        self.max_new_tokens = max_new_tokens
        self.gate_threshold = gate_threshold
        np, ort, Tokenizer = onnx_runtime_modules()
        self.np = np
        encoder_path = self.directory / ENCODER_FILE
        decoder_path = self.directory / DECODER_FILE
        tokenizer_path = self.directory / TOKENIZER_FILE
        for path in (encoder_path, decoder_path, tokenizer_path):
            if not path.is_file():
                raise EvalError(f"missing {path.name} in {self.directory}")
        options = ort.SessionOptions()
        self.encoder = ort.InferenceSession(
            str(encoder_path), sess_options=options, providers=["CPUExecutionProvider"]
        )
        self.decoder = ort.InferenceSession(
            str(decoder_path), sess_options=options, providers=["CPUExecutionProvider"]
        )
        self.encoder_outputs = [entry.name for entry in self.encoder.get_outputs()]
        self.encoder_inputs = [entry.name for entry in self.encoder.get_inputs()]
        self.decoder_inputs = [entry.name for entry in self.decoder.get_inputs()]
        self.decoder_outputs = [entry.name for entry in self.decoder.get_outputs()]
        self.num_layers = cached_layer_count(self.decoder_outputs)

        self.cached_session = None
        cached_path = self.directory / DECODER_PAST_FILE
        if use_kv_cache and cached_path.is_file():
            candidate = ort.InferenceSession(
                str(cached_path), sess_options=options, providers=["CPUExecutionProvider"]
            )
            names = [entry.name for entry in candidate.get_outputs()]
            layers = cached_layer_count(names)
            if layers and layers == self.num_layers:
                self.cached_session = candidate
                self.cached_inputs = [entry.name for entry in candidate.get_inputs()]
                self.cached_outputs = names
            elif candidate is not None:
                raise EvalError(
                    f"{DECODER_PAST_FILE} covers {layers} layers but "
                    f"{DECODER_FILE} covers {self.num_layers}; the export is inconsistent"
                )

        self.tokenizer = Tokenizer.from_file(str(tokenizer_path))
        self.tokenizer.no_padding()
        self.tokenizer.no_truncation()
        self.eos_id = self.tokenizer.token_to_id("</s>")
        if self.eos_id is None:
            raise EvalError("tokenizer.json has no </s> token to stop on")
        start = self.tokenizer.token_to_id("<pad>")
        self.start_id = 0 if start is None else start
        self.stats = {
            "encodes": 0,
            "gate_skips": 0,
            "cache_steps": 0,
            "plain_steps": 0,
            "gate_probability": 0.0,
        }

    @property
    def has_gate(self) -> bool:
        return "needs_edit_logit" in self.encoder_outputs

    def _encode(self, text: str):
        encoded = self.tokenizer.encode(self.prefix + text)
        input_ids = self.np.array([encoded.ids], dtype=self.np.int64)
        attention_mask = self.np.array([encoded.attention_mask], dtype=self.np.int64)
        outputs = self.encoder.run(
            None, encoder_feeds(self.encoder_inputs, input_ids, attention_mask)
        )
        named = dict(zip(self.encoder_outputs, outputs))
        hidden = named.get("last_hidden_state", outputs[0])
        self.stats["encodes"] += 1
        return hidden, attention_mask, named

    def gate_score(self, named: dict) -> float | None:
        logit = named.get("needs_edit_logit")
        if logit is None:
            return None
        return gate_probability(self.np.asarray(logit).reshape(-1)[0])

    def _decode_plain(self, hidden, attention_mask) -> list[int]:
        generated: list[int] = []
        for _ in range(self.max_new_tokens):
            steps = self.np.array([[self.start_id, *generated]], dtype=self.np.int64)
            outputs = self.decoder.run(
                None, step_feeds(self.decoder_inputs, steps, attention_mask, hidden)
            )
            self.stats["plain_steps"] += 1
            logits = dict(zip(self.decoder_outputs, outputs)).get("logits", outputs[0])
            next_id = int(self.np.argmax(logits[0, -1, :]))
            if next_id == self.eos_id:
                break
            generated.append(next_id)
        return generated

    def _decode_cached(self, hidden, attention_mask) -> list[int]:
        generated: list[int] = []
        past: dict | None = None
        token = self.start_id
        for _ in range(self.max_new_tokens):
            steps = self.np.array([[token]], dtype=self.np.int64)
            if past is None:
                outputs = self.decoder.run(
                    None, step_feeds(self.decoder_inputs, steps, attention_mask, hidden)
                )
                names = self.decoder_outputs
                self.stats["plain_steps"] += 1
            else:
                outputs = self.cached_session.run(
                    None,
                    step_feeds(self.cached_inputs, steps, attention_mask, hidden, past),
                )
                names = self.cached_outputs
                self.stats["cache_steps"] += 1
            named = dict(zip(names, outputs))
            logits = named.get("logits", outputs[0])
            present = {
                name: value for name, value in named.items() if name.startswith(PRESENT)
            }
            past = merge_past(past or {}, present, self.num_layers)
            next_id = int(self.np.argmax(logits[0, -1, :]))
            if next_id == self.eos_id:
                break
            generated.append(next_id)
            token = next_id
        return generated

    def fix(self, text: str) -> str:
        hidden, attention_mask, named = self._encode(text)
        probability = self.gate_score(named)
        if probability is not None:
            self.stats["gate_probability"] += probability
            if should_skip(probability, self.gate_threshold):
                self.stats["gate_skips"] += 1
                return text
        if self.cached_session is not None:
            generated = self._decode_cached(hidden, attention_mask)
        else:
            generated = self._decode_plain(hidden, attention_mask)
        return self.tokenizer.decode(generated, skip_special_tokens=True).strip()


def evaluate_onnx(
    cases: Sequence[Case],
    onnx_dir: Path | str,
    prefix: str | None = None,
    gate_threshold: float | None = None,
    use_kv_cache: bool | None = None,
    stats: dict | None = None,
) -> list[CaseOutcome]:
    """Score the ONNX export, reading its ``mend_config.json`` for the defaults."""

    settings = resolve_onnx_settings(
        onnx_dir,
        prefix=prefix,
        gate_threshold=gate_threshold,
        use_kv_cache=use_kv_cache,
    )
    model = OnnxSeq2Seq(
        onnx_dir,
        prefix=settings.prefix,
        gate_threshold=settings.gate_threshold,
        use_kv_cache=settings.use_kv_cache,
    )
    outcomes: list[CaseOutcome] = []
    for case in cases:
        started = time.perf_counter()
        output = model.fix(case.input)
        elapsed_ms = (time.perf_counter() - started) * 1000.0
        outcomes.append(
            score_case(
                case,
                issues_from_edit(case.input, output),
                elapsed_ms=elapsed_ms,
            )
        )
    if stats is not None:
        stats.update(describe_gate(model))
    return outcomes


def describe_gate(model: OnnxSeq2Seq) -> dict:
    """The gate numbers to report next to the scores."""

    encodes = model.stats.get("encodes", 0)
    skips = model.stats.get("gate_skips", 0)
    gate = {
        "present": model.has_gate,
        "threshold": model.gate_threshold,
        "encoded": encodes,
        "skipped": skips,
        "skip_pct": _pct(skips, encodes),
    }
    if encodes and model.has_gate:
        gate["mean_probability"] = model.stats.get("gate_probability", 0.0) / encodes
    if model.cached_session is not None:
        gate["cache_steps"] = model.stats.get("cache_steps", 0)
    return gate


# --------------------------------------------------------------------------
# Reporting
# --------------------------------------------------------------------------


def _number(value: float | None, suffix: str = "") -> str:
    if value is None:
        return "-"
    return f"{value:.1f}{suffix}"


def format_table(headers: Sequence[str], rows: Sequence[Sequence[str]]) -> str:
    widths = [len(header) for header in headers]
    for row in rows:
        for index, cell in enumerate(row):
            widths[index] = max(widths[index], len(cell))
    lines = []
    head = "  ".join(
        header.ljust(width) if index == 0 else header.rjust(width)
        for index, (header, width) in enumerate(zip(headers, widths))
    )
    lines.append(head)
    for row in rows:
        lines.append(
            "  ".join(
                cell.ljust(width) if index == 0 else cell.rjust(width)
                for index, (cell, width) in enumerate(zip(row, widths))
            )
        )
    return "\n".join(lines)


@dataclass
class ModelReport:
    name: str
    backend: str
    outcomes: list[CaseOutcome]
    warning: str | None = None
    gate: dict | None = None

    @property
    def summary(self) -> dict:
        return summarize(self.outcomes)

    @property
    def categories(self) -> list[dict]:
        return summarize_categories(self.outcomes)

    def suite_summary(self, suite: str) -> dict | None:
        members = [outcome for outcome in self.outcomes if outcome.suite == suite]
        return summarize(members) if members else None

    def suite_rows(self, suites: Sequence[str]) -> dict:
        rows = {}
        for suite in suites:
            summary = self.suite_summary(suite)
            if summary is not None:
                rows[suite] = summary
        return rows


def _failures(report: ModelReport) -> list[CaseOutcome]:
    return [
        outcome
        for outcome in report.outcomes
        if (outcome.clean and outcome.false_positive) or (not outcome.clean and not outcome.exact)
    ]


def gate_line(gate: dict | None) -> str | None:
    """One readable sentence about what the gate did."""

    if not gate or not gate.get("present"):
        return None
    threshold = gate.get("threshold")
    if threshold is None:
        return (
            "gate: the export has one but no threshold was configured, "
            "so every sentence was decoded"
        )
    skipped = gate.get("skipped", 0)
    encoded = gate.get("encoded", 0)
    share = gate.get("skip_pct")
    share_text = "n/a" if share is None else f"{share:.1f}%"
    return (
        f"gate: skipped {share_text} of the sentences at threshold {threshold:g} "
        f"({skipped} of {encoded} left untouched)"
    )


def report(
    reports: Sequence[ModelReport],
    show_failures: int = 10,
    out=None,
    suites: Sequence[str] = (),
) -> None:
    stream = sys.stdout if out is None else out
    print("", file=stream)
    show_gate = any(entry.gate and entry.gate.get("present") for entry in reports)
    headers = ["Model", "Caught %", "Exact %", "Clean FP %"]
    if show_gate:
        headers.append("Gate skip %")
    headers.extend(["Avg ms", "P95 ms"])
    rows = []
    for report_entry in reports:
        summary = report_entry.summary
        row = [
            report_entry.name,
            _number(summary["caught_pct"]),
            _number(summary["exact_pct"]),
            _number(summary["false_positive_pct"]),
        ]
        if show_gate:
            gate = report_entry.gate or {}
            row.append(_number(gate.get("skip_pct")))
        row.extend([_number(summary["avg_ms"]), _number(summary["p95_ms"])])
        rows.append(row)
    print(format_table(headers, rows), file=stream)
    first = reports[0].summary if reports else {"cases": 0}
    print(
        f"\n{first['cases']} cases scored "
        f"({first.get('error_cases', 0)} with errors, {first.get('clean_cases', 0)} clean).",
        file=stream,
    )
    for report_entry in reports:
        line = gate_line(report_entry.gate)
        if line is not None:
            print(f"{report_entry.name}: {line}", file=stream)
    if any(entry.backend == "cli" for entry in reports):
        print(
            "Timings include starting the mend binary once per case, "
            "so compare models within one build.",
            file=stream,
        )

    if suites:
        print("\nScores by suite", file=stream)
        suite_rows = []
        for report_entry in reports:
            for suite in suites:
                summary = report_entry.suite_summary(suite)
                if summary is None:
                    continue
                suite_rows.append(
                    [
                        report_entry.name,
                        suite,
                        str(summary["cases"]),
                        _number(summary["caught_pct"]),
                        _number(summary["exact_pct"]),
                        _number(summary["false_positive_pct"]),
                        _number(summary["avg_ms"]),
                    ]
                )
        print(
            format_table(
                ["Model", "Suite", "Cases", "Caught %", "Exact %", "Clean FP %", "Avg ms"],
                suite_rows,
            ),
            file=stream,
        )

    for report_entry in reports:
        print(f"\n{report_entry.name} by category", file=stream)
        category_rows = []
        for entry in report_entry.categories:
            category_rows.append(
                [
                    entry["category"],
                    str(entry["cases"]),
                    _number(entry["caught_pct"]),
                    _number(entry["exact_pct"]),
                    _number(entry["false_positive_pct"]),
                    _number(entry["avg_ms"]),
                ]
            )
        print(
            format_table(
                ["Category", "Cases", "Caught %", "Exact %", "Clean FP %", "Avg ms"],
                category_rows,
            ),
            file=stream,
        )
        if report_entry.warning:
            print(f"warning: {report_entry.warning}", file=stream)

    if show_failures <= 0:
        return
    for report_entry in reports:
        failures = _failures(report_entry)
        if not failures:
            print(f"\n{report_entry.name}: no failures to show.", file=stream)
            continue
        print(
            f"\n{report_entry.name}: {len(failures)} failures "
            f"(showing {min(show_failures, len(failures))})",
            file=stream,
        )
        for outcome in failures[:show_failures]:
            if outcome.clean:
                print(f"  [{outcome.category}] false positive: {outcome.text!r}", file=stream)
            else:
                print(f"  [{outcome.category}] miss: {outcome.text!r}", file=stream)
                print(f"      expected {outcome.expected!r}", file=stream)
                if outcome.reconstructed != outcome.text:
                    print(f"      got      {outcome.reconstructed!r}", file=stream)
            for issue in outcome.issues[:4]:
                print(f"      reported {issue.describe()}", file=stream)
            if outcome.note:
                print(f"      note: {outcome.note}", file=stream)


def build_payload(reports: Sequence[ModelReport], cases: Sequence[Case], args) -> dict:
    suites = sorted({case.suite for case in cases if case.suite})
    return {
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "corpus": {
            "directory": str(args.corpus_dir),
            "extra": None if args.extra_cases is None else str(args.extra_cases),
            "cases": sum(1 for case in cases if not case.suite),
            "clean": sum(1 for case in cases if not case.suite and case.clean),
            "errors": sum(1 for case in cases if not case.suite and not case.clean),
        },
        "suites": [
            {
                "name": suite,
                "cases": sum(1 for case in cases if case.suite == suite),
                "clean": sum(1 for case in cases if case.suite == suite and case.clean),
                "errors": sum(
                    1 for case in cases if case.suite == suite and not case.clean
                ),
            }
            for suite in suites
        ],
        "models": [
            {
                "model": entry.name,
                "backend": entry.backend,
                "warning": entry.warning,
                "gate": entry.gate,
                "summary": entry.summary,
                "categories": entry.categories,
                "suites": entry.suite_rows(suites),
                "failures": [
                    {
                        "category": outcome.category,
                        "input": outcome.text,
                        "expected": outcome.expected,
                        "reconstructed": outcome.reconstructed,
                        "clean": outcome.clean,
                        "exact": outcome.exact,
                        "caught": outcome.caught,
                        "issues": [
                            {
                                "line": issue.line,
                                "col": issue.col,
                                "kind": issue.kind,
                                "rule": issue.rule,
                                "original": issue.original,
                                "suggestions": issue.suggestions,
                                "message": issue.message,
                            }
                            for issue in outcome.issues
                        ],
                    }
                    for outcome in _failures(entry)
                ],
            }
            for entry in reports
        ],
    }


# --------------------------------------------------------------------------
# Entry point
# --------------------------------------------------------------------------


def parse_arguments(argv: Sequence[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Score Mend models against the local eval corpus.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=(
            "The CLI backend parses `mend check` output, so it scores what a user\n"
            "sees in the popup. The ONNX backend decodes the sentence directly."
        ),
    )
    parser.add_argument(
        "--models",
        default=None,
        help="Comma separated model keys for `mend check --model` "
        "(rules-only, distilbert-mlm, gec-t5-small, coedit-base, local-llm)",
    )
    parser.add_argument(
        "--model-dir",
        default=None,
        help="Directory passed to `mend check --model-dir` instead of a model key",
    )
    parser.add_argument(
        "--mend-bin",
        default=None,
        help="Path to the mend binary (default: auto detect a local build)",
    )
    parser.add_argument(
        "--onnx-dir",
        default=None,
        help="Directory with encoder_model.onnx, decoder_model.onnx and tokenizer.json",
    )
    parser.add_argument(
        "--prefix",
        default=None,
        help="Prompt put in front of each input in ONNX mode "
        f"(default: mend_config.json, then {DEFAULT_PREFIX!r})",
    )
    parser.add_argument(
        "--gate-threshold",
        type=float,
        default=None,
        metavar="P",
        help="Skip the decoder when the gate scores a sentence below P "
        "(default: mend_config.json, then no skipping)",
    )
    parser.add_argument(
        "--no-kv-cache",
        action="store_true",
        help="Ignore decoder_with_past_model.onnx and decode without a cache",
    )
    parser.add_argument(
        "--jsonl-suite",
        action="append",
        default=[],
        metavar="NAME=PATH",
        help="Score a held out JSONL suite as well, repeatable "
        "(for example --jsonl-suite jfleg=data/eval_jfleg.jsonl)",
    )
    parser.add_argument(
        "--no-default-corpus",
        action="store_true",
        help="Skip the TOML corpus and score the --jsonl-suite files alone",
    )
    parser.add_argument(
        "--corpus-dir",
        default=str(DEFAULT_CORPUS_DIR),
        help="Directory with the Rust test corpus (default: crates/mend-core/tests/corpus)",
    )
    parser.add_argument(
        "--extra-cases",
        default=str(DEFAULT_EXTRA_CASES),
        help="Optional extra TOML file of cases (default: scripts/train/eval_cases.toml)",
    )
    parser.add_argument(
        "--no-extra-cases",
        action="store_true",
        help="Ignore the extra case file even when it exists",
    )
    parser.add_argument(
        "--show-failures",
        type=int,
        default=10,
        metavar="N",
        help="Show up to N concrete misses and false positives per model (default: 10)",
    )
    parser.add_argument(
        "--json-out",
        default=None,
        metavar="PATH",
        help="Write the structured benchmark results to PATH",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT,
        metavar="SECONDS",
        help=f"Timeout for one `mend check` run (default: {DEFAULT_TIMEOUT:g})",
    )
    parser.add_argument(
        "--limit",
        type=int,
        default=0,
        metavar="N",
        help="Only run the first N cases, for a quick smoke test",
    )
    return parser.parse_args(argv)


def model_keys(raw: str | None) -> list[str]:
    if not raw:
        return []
    keys = [key.strip() for key in raw.split(",") if key.strip()]
    unknown = [key for key in keys if key not in KNOWN_MODELS]
    if unknown:
        raise EvalError(
            f"unknown model {', '.join(unknown)}; "
            f"known keys: {', '.join(KNOWN_MODELS)}"
        )
    return keys


def main(argv: Sequence[str] | None = None) -> int:
    args = parse_arguments(argv)
    extra = None if args.no_extra_cases else args.extra_cases
    corpus_cases = [] if args.no_default_corpus else load_cases(args.corpus_dir, extra)
    try:
        suite_cases, suite_names = load_suites(args.jsonl_suite)
    except EvalError as error:
        print(f"mend-eval: {error}", file=sys.stderr)
        return 2
    cases = corpus_cases + suite_cases
    if not cases:
        print(
            "no cases found; check --corpus-dir, --extra-cases and --jsonl-suite",
            file=sys.stderr,
        )
        return 2
    if args.limit > 0:
        cases = cases[: args.limit]

    reports: list[ModelReport] = []
    try:
        keys = model_keys(args.models)
        if args.onnx_dir:
            gate_stats: dict = {}
            reports.append(
                ModelReport(
                    name=f"onnx:{Path(args.onnx_dir).name}",
                    backend="onnx",
                    outcomes=evaluate_onnx(
                        cases,
                        args.onnx_dir,
                        prefix=args.prefix,
                        gate_threshold=args.gate_threshold,
                        use_kv_cache=False if args.no_kv_cache else None,
                        stats=gate_stats,
                    ),
                    gate=gate_stats,
                )
            )
        if keys or args.model_dir or not reports:
            binary = find_mend_binary(args.mend_bin)
            if not keys and not args.model_dir:
                keys = ["rules-only"]
            for key in keys:
                outcomes, warning = evaluate_cli(
                    cases, key, None, binary=binary, timeout=args.timeout
                )
                reports.append(
                    ModelReport(name=key, backend="cli", outcomes=outcomes, warning=warning)
                )
            if args.model_dir:
                label = f"dir:{Path(args.model_dir).name}"
                outcomes, warning = evaluate_cli(
                    cases, None, args.model_dir, binary=binary, timeout=args.timeout
                )
                reports.append(
                    ModelReport(name=label, backend="cli", outcomes=outcomes, warning=warning)
                )
    except EvalError as error:
        print(f"mend-eval: {error}", file=sys.stderr)
        return 2

    report(reports, show_failures=args.show_failures, suites=suite_names)
    if args.json_out:
        payload = build_payload(reports, cases, args)
        destination = Path(args.json_out).expanduser()
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_text(json.dumps(payload, indent=2, ensure_ascii=False), encoding="utf-8")
        print(f"\nwrote {destination}", file=sys.stdout)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
