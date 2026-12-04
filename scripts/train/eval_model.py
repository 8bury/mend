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
    """One sentence pair taken from the corpus."""

    category: str
    input: str
    expected: str
    note: str = ""
    source: str = ""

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


class OnnxSeq2Seq:
    """Greedy decoder for a T5 style ONNX export."""

    def __init__(self, directory: Path | str, prefix: str = DEFAULT_PREFIX, max_new_tokens: int = 64):
        self.directory = Path(directory).expanduser()
        self.prefix = prefix
        self.max_new_tokens = max_new_tokens
        np, ort, Tokenizer = onnx_runtime_modules()
        self.np = np
        encoder_path = self.directory / "encoder_model.onnx"
        decoder_path = self.directory / "decoder_model.onnx"
        tokenizer_path = self.directory / "tokenizer.json"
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
        self.tokenizer = Tokenizer.from_file(str(tokenizer_path))
        self.tokenizer.no_padding()
        self.tokenizer.no_truncation()
        self.eos_id = self.tokenizer.token_to_id("</s>")
        if self.eos_id is None:
            raise EvalError("tokenizer.json has no </s> token to stop on")
        start = self.tokenizer.token_to_id("<pad>")
        self.start_id = 0 if start is None else start

    def _encoder_feeds(self, input_ids, attention_mask) -> dict:
        feeds = {}
        for entry in self.encoder.get_inputs():
            if entry.name == "input_ids":
                feeds[entry.name] = input_ids
            elif entry.name == "attention_mask":
                feeds[entry.name] = attention_mask
            else:  # pragma: no cover - depends on the export
                raise EvalError(f"unsupported encoder input `{entry.name}`")
        return feeds

    def _decoder_feeds(self, steps, attention_mask, hidden) -> dict:
        feeds = {}
        for entry in self.decoder.get_inputs():
            name = entry.name
            if name in ("input_ids", "decoder_input_ids"):
                feeds[name] = steps
            elif name in ("encoder_attention_mask", "attention_mask"):
                feeds[name] = attention_mask
            elif name in ("encoder_hidden_states", "last_hidden_state", "hidden_states"):
                feeds[name] = hidden
            else:  # pragma: no cover - depends on the export
                raise EvalError(
                    f"unsupported decoder input `{name}`; export without a past key value cache"
                )
        return feeds

    def fix(self, text: str) -> str:
        encoded = self.tokenizer.encode(self.prefix + text)
        input_ids = self.np.array([encoded.ids], dtype=self.np.int64)
        attention_mask = self.np.array([encoded.attention_mask], dtype=self.np.int64)
        hidden = self.encoder.run(None, self._encoder_feeds(input_ids, attention_mask))[0]
        generated: list[int] = []
        for _ in range(self.max_new_tokens):
            steps = self.np.array([[self.start_id, *generated]], dtype=self.np.int64)
            logits = self.decoder.run(
                None, self._decoder_feeds(steps, attention_mask, hidden)
            )[0]
            next_id = int(self.np.argmax(logits[0, -1, :]))
            if next_id == self.eos_id:
                break
            generated.append(next_id)
        return self.tokenizer.decode(generated, skip_special_tokens=True).strip()


def evaluate_onnx(
    cases: Sequence[Case],
    onnx_dir: Path | str,
    prefix: str = DEFAULT_PREFIX,
) -> list[CaseOutcome]:
    model = OnnxSeq2Seq(onnx_dir, prefix=prefix)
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
    return outcomes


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

    @property
    def summary(self) -> dict:
        return summarize(self.outcomes)

    @property
    def categories(self) -> list[dict]:
        return summarize_categories(self.outcomes)


def _failures(report: ModelReport) -> list[CaseOutcome]:
    return [
        outcome
        for outcome in report.outcomes
        if (outcome.clean and outcome.false_positive) or (not outcome.clean and not outcome.exact)
    ]


def report(reports: Sequence[ModelReport], show_failures: int = 10, out=None) -> None:
    stream = sys.stdout if out is None else out
    print("", file=stream)
    rows = []
    for report_entry in reports:
        summary = report_entry.summary
        rows.append(
            [
                report_entry.name,
                _number(summary["caught_pct"]),
                _number(summary["exact_pct"]),
                _number(summary["false_positive_pct"]),
                _number(summary["avg_ms"]),
                _number(summary["p95_ms"]),
            ]
        )
    print(
        format_table(
            ["Model", "Caught %", "Exact %", "Clean FP %", "Avg ms", "P95 ms"], rows
        ),
        file=stream,
    )
    first = reports[0].summary if reports else {"cases": 0}
    print(
        f"\n{first['cases']} cases from the corpus "
        f"({first.get('error_cases', 0)} with errors, {first.get('clean_cases', 0)} clean).",
        file=stream,
    )
    if any(entry.backend == "cli" for entry in reports):
        print(
            "Timings include starting the mend binary once per case, "
            "so compare models within one build.",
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
    return {
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "corpus": {
            "directory": str(args.corpus_dir),
            "extra": None if args.extra_cases is None else str(args.extra_cases),
            "cases": len(cases),
            "clean": sum(1 for case in cases if case.clean),
            "errors": sum(1 for case in cases if not case.clean),
        },
        "models": [
            {
                "model": entry.name,
                "backend": entry.backend,
                "warning": entry.warning,
                "summary": entry.summary,
                "categories": entry.categories,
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
        default=DEFAULT_PREFIX,
        help=f"Prompt put in front of each input in ONNX mode (default: {DEFAULT_PREFIX!r})",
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
    cases = load_cases(args.corpus_dir, extra)
    if not cases:
        print("no cases found; check --corpus-dir and --extra-cases", file=sys.stderr)
        return 2
    if args.limit > 0:
        cases = cases[: args.limit]

    reports: list[ModelReport] = []
    try:
        keys = model_keys(args.models)
        if args.onnx_dir:
            reports.append(
                ModelReport(
                    name=f"onnx:{Path(args.onnx_dir).name}",
                    backend="onnx",
                    outcomes=evaluate_onnx(cases, args.onnx_dir, prefix=args.prefix),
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

    report(reports, show_failures=args.show_failures)
    if args.json_out:
        payload = build_payload(reports, cases, args)
        destination = Path(args.json_out).expanduser()
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_text(json.dumps(payload, indent=2, ensure_ascii=False), encoding="utf-8")
        print(f"\nwrote {destination}", file=sys.stdout)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
