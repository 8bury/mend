"""Tests for the local model evaluation script.

Run them with::

    python3 -m unittest discover -s scripts/train -p 'test_eval_model.py'
"""

from __future__ import annotations

import io
import json
import os
import stat
import subprocess
import sys
import tempfile
import textwrap
import types
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import eval_model as ev  # noqa: E402


def make_issue(
    text: str,
    original: str,
    suggestions: list[str],
    kind: str = "Grammar",
    rule: str = "Test",
    message: str = "a test issue",
) -> ev.Issue:
    start = text.index(original)
    return ev.Issue(
        line=1,
        col=start + 1,
        kind=kind,
        rule=rule,
        original=original,
        suggestions=suggestions,
        message=message,
        start=start,
        end=start + len(original),
    )


def write_toml(directory: Path, name: str, body: str) -> Path:
    path = directory / name
    path.write_text(textwrap.dedent(body).lstrip(), encoding="utf-8")
    return path


class RustDebugStringTests(unittest.TestCase):
    def test_plain_string(self):
        value, position = ev.parse_rust_debug_string('"died" -> dyed', 0)
        self.assertEqual(value, "died")
        self.assertEqual(position, len('"died"'))

    def test_escapes(self):
        value, position = ev.parse_rust_debug_string(r'"a\"b\\c\nd\te"', 0)
        self.assertEqual(value, 'a"b\\c\nd\te')
        self.assertEqual(position, len(r'"a\"b\\c\nd\te"'))

    def test_unicode_brace_escape(self):
        value, _ = ev.parse_rust_debug_string(r'"\u{2019}"', 0)
        self.assertEqual(value, "\u2019")

    def test_unterminated_string_raises(self):
        with self.assertRaises(ValueError):
            ev.parse_rust_debug_string('"open', 0)

    def test_not_a_string_raises(self):
        with self.assertRaises(ValueError):
            ev.parse_rust_debug_string("plain", 0)


class IssueLineTests(unittest.TestCase):
    def test_single_replacement(self):
        issue = ev.parse_issue_line(
            '1:4 WordChoice[Context] "died" -> dyed  (Did you mean "dyed"?)'
        )
        self.assertIsNotNone(issue)
        self.assertEqual((issue.line, issue.col), (1, 4))
        self.assertEqual((issue.kind, issue.rule), ("WordChoice", "Context"))
        self.assertEqual(issue.original, "died")
        self.assertEqual(issue.suggestions, ["dyed"])
        self.assertEqual(issue.message, 'Did you mean "dyed"?')

    def test_multiple_suggestions(self):
        issue = ev.parse_issue_line(
            '1:3 Spelling[SpellCheck] "recieve" -> receive, relieve, recipe  '
            "(Did you mean to spell `recieve` this way?)"
        )
        self.assertIsNotNone(issue)
        self.assertEqual(issue.suggestions, ["receive", "relieve", "recipe"])

    def test_removal_is_an_empty_suggestion(self):
        issue = ev.parse_issue_line(
            '1:7 Punctuation[CommaFixes] " " -> (remove)  '
            "(Don't use a space before a comma.)"
        )
        self.assertIsNotNone(issue)
        self.assertEqual(issue.suggestions, [""])

    def test_insertion_has_an_empty_original(self):
        issue = ev.parse_issue_line('1:5 Typo[The] "" -> in  (Insert `in` here.)')
        self.assertIsNotNone(issue)
        self.assertEqual(issue.original, "")
        self.assertEqual(issue.suggestions, ["in"])

    def test_multi_word_span_and_backticked_message(self):
        issue = ev.parse_issue_line(
            '1:1 Grammar[BrHeDont] "he dont" -> he doesn\'t  '
            "(`he` takes `doesn't`, not `don't`.)"
        )
        self.assertIsNotNone(issue)
        self.assertEqual(issue.original, "he dont")
        self.assertEqual(issue.suggestions, ["he doesn't"])
        self.assertEqual(issue.message, "`he` takes `doesn't`, not `don't`.")

    def test_message_may_contain_parentheses(self):
        issue = ev.parse_issue_line('1:1 Grammar[X] "a" -> b  (Use (this) form.)')
        self.assertIsNotNone(issue)
        self.assertEqual(issue.suggestions, ["b"])
        self.assertEqual(issue.message, "Use (this) form.")

    def test_suggestion_ending_with_a_space_is_kept(self):
        # The comma rule replaces "," with ", ", which shows up as three spaces
        # before the message.
        issue = ev.parse_issue_line(
            '1:12 Punctuation[CommaFixes] "," -> ,   (Use a space after a comma.)'
        )
        self.assertIsNotNone(issue)
        self.assertEqual(issue.suggestions, [", "])

    def test_issue_without_suggestions(self):
        issue = ev.parse_issue_line('1:1 Style[Passive] "was built"  (Avoid the passive.)')
        self.assertIsNotNone(issue)
        self.assertEqual(issue.suggestions, [])
        self.assertEqual(issue.message, "Avoid the passive.")

    def test_escaped_quote_in_original(self):
        issue = ev.parse_issue_line('1:2 Typo[Quote] "say \\"hi\\"" -> say "hello"  (Quoted.)')
        self.assertIsNotNone(issue)
        self.assertEqual(issue.original, 'say "hi"')

    def test_non_issue_lines_are_ignored(self):
        for line in ["", "   ", "mend: something happened", "not an issue", "1:2 broken"]:
            self.assertIsNone(ev.parse_issue_line(line), line)

    def test_parse_issue_output_mixes_noise_and_issues(self):
        stdout = "\n".join(
            [
                "mend: note on stdout",
                '1:3 Spelling[SpellCheck] "recieve" -> receive  (Spelling.)',
                '2:1 Typo[The] "teh" -> the  (Article.)',
                "",
            ]
        )
        issues = ev.parse_issue_output(stdout)
        self.assertEqual(len(issues), 2)
        self.assertEqual([issue.line for issue in issues], [1, 2])

    def test_unresolved_lines_flags_broken_issue_lines(self):
        stdout = '1:3 Spelling[SpellCheck] ?? broken  (Spelling.)\n'
        self.assertEqual(ev.unresolved_lines(stdout), [stdout.strip()])

    def test_describe_round_trips(self):
        line = (
            '1:3 Spelling[SpellCheck] "recieve" -> receive, relieve  '
            "(Did you mean to spell `recieve` this way?)"
        )
        self.assertEqual(ev.parse_issue_line(line).describe(), line)


class OffsetTests(unittest.TestCase):
    def test_offsets_on_the_first_line(self):
        text = "i recieve teh file"
        issues = ev.parse_issue_output(
            '1:3 Spelling[SpellCheck] "recieve" -> receive  (Spelling.)\n'
            '1:11 Typo[The] "teh" -> the  (Article.)\n'
        )
        ev.resolve_offsets(text, issues)
        self.assertEqual([(issue.start, issue.end) for issue in issues], [(2, 9), (10, 13)])

    def test_offsets_on_a_later_line(self):
        text = "i recieve teh file\nteh second line\n"
        issues = ev.parse_issue_output('2:1 Typo[The] "teh" -> the  (Article.)\n')
        ev.resolve_offsets(text, issues)
        self.assertEqual(issues[0].start, text.rindex("teh"))

    def test_columns_count_characters_not_bytes(self):
        text = "it doesn\u2019t knows how"
        issues = ev.parse_issue_output('1:12 Grammar[X] "knows" -> know  (Base verb.)\n')
        ev.resolve_offsets(text, issues)
        self.assertEqual(text[issues[0].start : issues[0].end], "knows")

    def test_offsets_survive_a_line_out_of_range(self):
        issues = ev.parse_issue_output('9:1 Typo[The] "teh" -> the  (Article.)\n')
        ev.resolve_offsets("short text", issues)
        self.assertEqual((issues[0].start, issues[0].end), (0, 0))

    def test_apply_issues_rebuilds_the_sentence(self):
        text = "i recieve teh file"
        issues = ev.parse_issue_output(
            '1:3 Spelling[SpellCheck] "recieve" -> receive  (Spelling.)\n'
            '1:11 Typo[The] "teh" -> the  (Article.)\n'
        )
        ev.resolve_offsets(text, issues)
        self.assertEqual(ev.apply_issues(text, issues), "i receive the file")

    def test_apply_issues_skips_overlaps_and_keeps_the_earliest_start(self):
        text = "i recieve teh file"
        first = make_issue(text, "recieve", ["receive"])
        overlapping = make_issue(text, "eve teh", ["EVE T"])
        for order in ([first, overlapping], [overlapping, first]):
            applied = ev.apply_issues(text, order)
            self.assertIn("receive", applied)
            self.assertNotIn("EVE T", applied)
            self.assertEqual(applied, "i receive teh file")

    def test_apply_issues_inserts_on_an_empty_span(self):
        text = "hello world"
        issue = ev.Issue(
            line=1,
            col=7,
            kind="Typo",
            rule="Insert",
            original="",
            suggestions=["there "],
            message="",
            start=6,
            end=6,
        )
        self.assertEqual(ev.apply_issues(text, [issue]), "hello there world")

    def test_apply_issues_without_suggestions_leaves_the_text(self):
        text = "i recieve teh file"
        issue = make_issue(text, "recieve", [])
        self.assertEqual(ev.apply_issues(text, [issue]), text)


class ScoringTests(unittest.TestCase):
    def case(self, text: str, expected: str, category: str = "homophone") -> ev.Case:
        return ev.Case(category=category, input=text, expected=expected, note="")

    def test_clean_case_passes_without_issues(self):
        text = "he is happy"
        outcome = ev.score_case(self.case(text, text), [])
        self.assertTrue(outcome.clean)
        self.assertTrue(outcome.exact)
        self.assertTrue(outcome.caught)
        self.assertFalse(outcome.false_positive)

    def test_clean_case_with_an_issue_is_a_false_positive(self):
        text = "i love radiohead"
        issue = make_issue(text, "radiohead", ["radioed"], kind="Spelling")
        outcome = ev.score_case(self.case(text, text), [issue])
        self.assertTrue(outcome.clean)
        self.assertTrue(outcome.false_positive)
        self.assertFalse(outcome.exact)
        self.assertFalse(outcome.caught)

    def test_error_case_repaired_exactly(self):
        text = "i recieve teh file"
        expected = "i receive the file"
        issues = ev.parse_issue_output(
            '1:3 Spelling[SpellCheck] "recieve" -> receive  (Spelling.)\n'
            '1:11 Typo[The] "teh" -> the  (Article.)\n'
        )
        outcome = ev.score_case(self.case(text, expected), issues)
        self.assertFalse(outcome.clean)
        self.assertTrue(outcome.exact)
        self.assertTrue(outcome.caught)
        self.assertEqual(outcome.reconstructed, expected)

    def test_error_case_caught_with_the_wrong_word(self):
        text = "The people is happy."
        expected = "The people are happy."
        issue = make_issue(text, "is", ["was"], kind="Agreement")
        outcome = ev.score_case(self.case(text, expected), [issue])
        self.assertTrue(outcome.caught)
        self.assertFalse(outcome.exact)
        self.assertEqual(outcome.reconstructed, "The people was happy.")

    def test_error_case_missed_entirely(self):
        text = "The people is happy."
        expected = "The people are happy."
        outcome = ev.score_case(self.case(text, expected), [])
        self.assertFalse(outcome.caught)
        self.assertFalse(outcome.exact)
        self.assertEqual(outcome.reconstructed, text)

    def test_error_case_with_one_of_two_edits_is_partial(self):
        text = "i recieve teh file"
        expected = "i receive the file"
        issue = make_issue(text, "recieve", ["receive"], kind="Spelling")
        outcome = ev.score_case(self.case(text, expected), [issue])
        self.assertFalse(outcome.caught)
        self.assertFalse(outcome.exact)
        self.assertEqual(outcome.reconstructed, "i receive teh file")
        summary = ev.summarize([outcome])
        self.assertEqual(summary["caught"], 0)
        self.assertEqual(summary["partial"], 1)

    def test_missing_space_is_a_changed_span(self):
        text = "hello world,how are you"
        expected = "hello world, how are you"
        issue = make_issue(text, ",", [", "], kind="Punctuation")
        outcome = ev.score_case(self.case(text, expected), [issue])
        self.assertTrue(outcome.caught)
        self.assertTrue(outcome.exact)

    def test_span_touched_ignores_issues_without_suggestions(self):
        text = "The people is happy."
        issue = make_issue(text, "is", [])
        self.assertFalse(ev.span_touched((11, 13), [issue]))
        self.assertTrue(ev.span_touched((11, 13), [make_issue(text, "is", ["are"])]))

    def test_changed_spans_reports_zero_width_insertions(self):
        source = "hello world,how"
        target = "hello world, how"
        spans = ev.changed_spans(source, target)
        self.assertTrue(spans)
        self.assertTrue(all(start == end for start, end in spans))

    def test_scores_ignore_case_and_spacing(self):
        text = "The people is happy."
        expected = "the people are happy."
        issue = make_issue(text, "is", ["are"])
        outcome = ev.score_case(self.case(text, expected), [issue])
        self.assertTrue(outcome.exact)


class EditTests(unittest.TestCase):
    def test_edit_round_trips_through_apply(self):
        source = "i recieve teh file"
        target = "i receive the file"
        issues = ev.issues_from_edit(source, target)
        self.assertEqual(ev.apply_issues(source, issues), target)
        self.assertEqual(sorted(issue.original for issue in issues), ["recieve", "teh"])

    def test_edit_that_inserts_a_word(self):
        source = "hello world"
        target = "hello there world"
        issues = ev.issues_from_edit(source, target)
        self.assertEqual(len(issues), 1)
        self.assertEqual(issues[0].original, "")
        self.assertEqual(issues[0].suggestions[0].strip(), "there")
        self.assertEqual(ev.apply_issues(source, issues), target)

    def test_unchanged_text_has_no_issues(self):
        self.assertEqual(ev.issues_from_edit("same", "same"), [])

    def test_edit_output_scores_exact(self):
        case = ev.Case(category="x", input="i recieve teh file", expected="i receive the file")
        outcome = ev.score_case(
            case, ev.issues_from_edit(case.input, case.expected), elapsed_ms=1.0
        )
        self.assertTrue(outcome.exact)
        self.assertTrue(outcome.caught)


class CorpusTests(unittest.TestCase):
    def test_category_names(self):
        self.assertEqual(ev.category_for("brazilian.toml"), "brazilian")
        self.assertEqual(ev.category_for("casual-english.toml"), "casual_clean")
        self.assertEqual(ev.category_for("known-bad.toml"), "known_bad")
        self.assertEqual(ev.category_for("homophone_clean.toml"), "homophone_clean")

    def test_loads_corpus_and_skips_disabled_cases(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            write_toml(
                directory,
                "brazilian.toml",
                """
                [[case]]
                input = "The people is happy."
                expected = "The people are happy."
                note = "plural"

                [[case]]
                input = "The people is happy."
                expected = "The people is happy."
                brazilian = false
                note = "pack off"
                """,
            )
            write_toml(
                directory,
                "casual-english.toml",
                """
                [[case]]
                input = "lost my bus ticket"
                expected = "lost my bus ticket"
                """,
            )
            write_toml(
                directory,
                "known-bad.toml",
                """
                [[case]]
                input = "The informations are correct."
                expected = "The information is correct."
                known_bad = true
                """,
            )
            cases = ev.load_cases(directory, extra=None)
        self.assertEqual([case.category for case in cases], ["brazilian", "casual_clean", "known_bad"])
        self.assertEqual(cases[0].note, "plural")
        self.assertTrue(cases[1].clean)
        self.assertFalse(cases[0].clean)

    def test_extra_cases_use_their_own_category(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            corpus = directory / "corpus"
            corpus.mkdir()
            write_toml(
                corpus,
                "brazilian.toml",
                """
                [[case]]
                input = "I have 25 years."
                expected = "I am 25 years old."
                """,
            )
            extra = write_toml(
                directory,
                "eval_cases.toml",
                """
                [[case]]
                category = "homophone"
                input = "he died his hair"
                expected = "he dyed his hair"
                note = "died versus dyed"

                [[case]]
                category = "homophone_clean"
                input = "he died yesterday"
                expected = "he died yesterday"
                note = "the real past tense"
                """,
            )
            cases = ev.load_cases(corpus, extra=extra)
        self.assertEqual(
            [case.category for case in cases], ["brazilian", "homophone", "homophone_clean"]
        )
        self.assertEqual(cases[1].note, "died versus dyed")
        self.assertEqual(cases[1].source, str(extra))

    def test_missing_paths_are_not_an_error(self):
        with tempfile.TemporaryDirectory() as workspace:
            missing = Path(workspace) / "nope"
            self.assertEqual(ev.load_cases(missing, extra=missing / "x.toml"), [])

    def test_broken_toml_is_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            (directory / "broken.toml").write_text("[[case]\ninput =", encoding="utf-8")
            with self.assertRaises(ev.EvalError):
                ev.load_cases(directory, extra=None)

    def test_case_without_input_is_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            write_toml(directory, "brazilian.toml", '[[case]]\nexpected = "x"\n')
            with self.assertRaises(ev.EvalError):
                ev.load_cases(directory, extra=None)

    def test_expected_defaults_to_input(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            write_toml(directory, "brazilian.toml", '[[case]]\ninput = "a bit"\n')
            cases = ev.load_cases(directory, extra=None)
        self.assertTrue(cases[0].clean)

    def test_repository_corpus_loads(self):
        if not ev.DEFAULT_CORPUS_DIR.is_dir():
            self.skipTest("the Rust corpus is not next to this checkout")
        cases = ev.load_cases()
        self.assertGreater(len(cases), 20)
        categories = {case.category for case in cases}
        self.assertTrue({"brazilian", "casual_clean", "known_bad"} & categories)
        self.assertTrue(all(case.input for case in cases))
        self.assertTrue(any(case.clean for case in cases))
        self.assertTrue(any(not case.clean for case in cases))


class MetricsTests(unittest.TestCase):
    def outcomes(self) -> list[ev.CaseOutcome]:
        cases = [
            ("clean pass", "he is fine", "he is fine", []),
            ("clean fp", "i love radiohead", "i love radiohead", [("radiohead", "radioed")]),
            ("exact", "the people is happy", "the people are happy", [("is", "are")]),
            ("caught", "the people is happy", "the people are happy", [("is", "was")]),
            ("partial", "i recieve teh file", "i receive the file", [("recieve", "receive")]),
            ("miss", "the people is happy", "the people are happy", []),
        ]
        outcomes = []
        for _, text, expected, edits in cases:
            issues = [make_issue(text, original, [fix]) for original, fix in edits]
            case = ev.Case(category="brazilian", input=text, expected=expected)
            outcomes.append(ev.score_case(case, issues, elapsed_ms=10.0))
        return outcomes

    def test_percentile(self):
        self.assertEqual(ev.percentile([], 0.95), 0.0)
        self.assertEqual(ev.percentile([7.0], 0.95), 7.0)
        self.assertEqual(ev.percentile([1, 2, 3, 10], 0.95), 10)
        self.assertEqual(ev.percentile([1, 2, 3, 10], 0.5), 2)

    def test_summary_counts(self):
        summary = ev.summarize(self.outcomes())
        self.assertEqual(summary["cases"], 6)
        self.assertEqual(summary["clean_cases"], 2)
        self.assertEqual(summary["error_cases"], 4)
        self.assertEqual(summary["exact"], 1)
        self.assertEqual(summary["caught"], 2)
        self.assertEqual(summary["partial"], 1)
        self.assertEqual(summary["false_positives"], 1)
        self.assertAlmostEqual(summary["caught_pct"], 50.0)
        self.assertAlmostEqual(summary["false_positive_pct"], 50.0)
        self.assertAlmostEqual(summary["avg_ms"], 10.0)
        self.assertAlmostEqual(summary["p95_ms"], 10.0)

    def test_summary_percentages_are_none_without_cases(self):
        summary = ev.summarize(self.outcomes()[:1])
        self.assertIsNone(summary["caught_pct"])
        self.assertIsNone(summary["exact_pct"])
        self.assertEqual(summary["false_positive_pct"], 0.0)
        error_only = ev.summarize(self.outcomes()[2:3])
        self.assertIsNone(error_only["false_positive_pct"])
        self.assertIsNotNone(error_only["caught_pct"])

    def test_categories_are_grouped_and_sorted(self):
        outcomes = self.outcomes()
        outcomes[0].category = "casual_clean"
        rows = ev.summarize_categories(outcomes)
        self.assertEqual([row["category"] for row in rows], ["brazilian", "casual_clean"])
        self.assertEqual(rows[1]["cases"], 1)


class CliTests(unittest.TestCase):
    def fake_binary(self, directory: Path, body: str, name: str = "mend") -> Path:
        path = directory / name
        path.write_text("#!/bin/sh\n" + body, encoding="utf-8")
        path.chmod(path.stat().st_mode | stat.S_IEXEC)
        return path

    def test_model_keys_are_parsed_and_trimmed(self):
        self.assertEqual(ev.model_keys("rules-only, distilbert-mlm"), ["rules-only", "distilbert-mlm"])
        self.assertEqual(ev.model_keys(""), [])
        self.assertEqual(ev.model_keys(None), [])

    def test_unknown_model_key_is_rejected(self):
        with self.assertRaises(ev.EvalError) as raised:
            ev.model_keys("rules-only,gec-t5")
        self.assertIn("gec-t5", str(raised.exception))
        self.assertIn("rules-only", str(raised.exception))

    def test_missing_model_directory_is_rejected(self):
        with tempfile.TemporaryDirectory() as workspace:
            binary = self.fake_binary(Path(workspace), "exit 0\n")
            cases = [ev.Case(category="x", input="a line", expected="a line")]
            with self.assertRaises(ev.EvalError) as raised:
                ev.evaluate_cli(cases, None, Path(workspace) / "absent", binary=binary)
        self.assertIn("no model directory", str(raised.exception))

    def test_missing_explicit_binary_is_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            with self.assertRaises(ev.EvalError):
                ev.find_mend_binary(str(Path(workspace) / "absent"))

    def test_command_shape_with_a_model_key(self):
        command = ev.cli_command(Path("/bin/mend"), Path("w.txt"), Path("s.toml"), "gec-t5-small")
        self.assertEqual(
            command,
            [
                "/bin/mend",
                "--words-file",
                "w.txt",
                "--settings-file",
                "s.toml",
                "check",
                "--model",
                "gec-t5-small",
            ],
        )

    def test_command_shape_with_a_model_directory(self):
        command = ev.cli_command(Path("/bin/mend"), Path("w"), Path("s"), None, "/models/x")
        self.assertIn("--model-dir", command)
        self.assertEqual(command[-1], "/models/x")
        self.assertNotIn("--model", command)

    def test_environment_disables_color_and_drops_the_library_path(self):
        os.environ["LD_LIBRARY_PATH"] = "/somewhere"
        try:
            env = ev.mend_environment()
        finally:
            del os.environ["LD_LIBRARY_PATH"]
        self.assertEqual(env["NO_COLOR"], "1")
        self.assertEqual(env["TERM"], "dumb")
        self.assertNotIn("LD_LIBRARY_PATH", env)

    def test_run_check_parses_issues_and_timing(self):
        with tempfile.TemporaryDirectory() as workspace:
            binary = self.fake_binary(
                Path(workspace),
                'cat > /dev/null\n'
                'printf \'1:3 Spelling[SpellCheck] "recieve" -> receive  (Spelling.)\\n\'\n'
                "exit 1\n",
            )
            run = ev.run_check([str(binary), "check"], "i recieve teh file")
        self.assertEqual(run.returncode, 1)
        self.assertEqual(len(run.issues), 1)
        self.assertEqual(run.issues[0].suggestions, ["receive"])
        self.assertGreaterEqual(run.elapsed_ms, 0.0)

    def test_run_check_reports_a_failing_binary(self):
        with tempfile.TemporaryDirectory() as workspace:
            binary = self.fake_binary(Path(workspace), "echo 'mend: broke' >&2\nexit 2\n")
            with self.assertRaises(ev.EvalError) as raised:
                ev.run_check([str(binary), "check"], "text")
        self.assertIn("exited 2", str(raised.exception))

    def test_evaluate_cli_end_to_end(self):
        with tempfile.TemporaryDirectory() as workspace:
            binary = self.fake_binary(
                Path(workspace),
                'cat > /dev/null\n'
                'printf \'1:3 Spelling[SpellCheck] "recieve" -> receive  (Spelling.)\\n\'\n'
                'printf \'1:11 Typo[The] "teh" -> the  (Article.)\\n\'\n'
                "exit 1\n",
            )
            cases = [
                ev.Case(category="brazilian", input="i recieve teh file", expected="i receive the file"),
                ev.Case(category="casual_clean", input="a clean line", expected="a clean line"),
            ]
            outcomes, warning = ev.evaluate_cli(cases, "rules-only", binary=binary)
        self.assertIsNone(warning)
        self.assertTrue(outcomes[0].exact)
        # The fake binary reports issues for every input, including the clean one.
        self.assertTrue(outcomes[1].false_positive)

    def test_evaluate_cli_surfaces_the_model_warning(self):
        with tempfile.TemporaryDirectory() as workspace:
            binary = self.fake_binary(
                Path(workspace),
                'cat > /dev/null\n'
                "echo 'the GEC-T5 model could not load (missing file); using rules only' >&2\n"
                "exit 0\n",
            )
            cases = [ev.Case(category="x", input="a line", expected="a line")]
            _, warning = ev.evaluate_cli(cases, "gec-t5-small", binary=binary)
        self.assertIn("could not load", warning)

    def test_unparseable_output_stops_the_run(self):
        with tempfile.TemporaryDirectory() as workspace:
            binary = self.fake_binary(
                Path(workspace),
                "cat > /dev/null\nprintf '1:3 Broken[Rule] no quotes here\\n'\nexit 1\n",
            )
            cases = [ev.Case(category="x", input="a line", expected="a line")]
            with self.assertRaises(ev.EvalError) as raised:
                ev.evaluate_cli(cases, "rules-only", binary=binary)
        self.assertIn("could not parse", str(raised.exception))


class ReportingTests(unittest.TestCase):
    def reports(self) -> list[ev.ModelReport]:
        text = "the people is happy"
        expected = "the people are happy"
        outcomes = [
            ev.score_case(
                ev.Case(category="brazilian", input=text, expected=expected),
                [make_issue(text, "is", ["are"])],
                elapsed_ms=12.0,
            ),
            ev.score_case(
                ev.Case(category="casual_clean", input="i love radiohead", expected="i love radiohead"),
                [make_issue("i love radiohead", "radiohead", ["radioed"])],
                elapsed_ms=8.0,
            ),
        ]
        return [ev.ModelReport(name="rules-only", backend="cli", outcomes=outcomes)]

    def test_format_table_aligns_columns(self):
        table = ev.format_table(["Model", "Caught %"], [["rules-only", "100.0"], ["x", "-"]])
        lines = table.splitlines()
        self.assertEqual(len(lines), 3)
        self.assertEqual(len({len(line) for line in lines}), 1)

    def test_report_shows_the_summary_and_failures(self):
        stream = io.StringIO()
        ev.report(self.reports(), show_failures=5, out=stream)
        output = stream.getvalue()
        self.assertIn("Caught %", output)
        self.assertIn("Clean FP %", output)
        self.assertIn("by category", output)
        self.assertIn("false positive", output)
        self.assertIn("radiohead", output)

    def test_report_without_failures(self):
        reports = self.reports()
        reports[0].outcomes = reports[0].outcomes[:1]
        quiet = io.StringIO()
        ev.report(reports, show_failures=5, out=quiet)
        self.assertIn("no failures to show", quiet.getvalue())
        self.assertNotIn("false positive", quiet.getvalue())
        silent = io.StringIO()
        ev.report(reports, show_failures=0, out=silent)
        self.assertNotIn("no failures", silent.getvalue())

    def test_payload_is_json_serializable(self):
        args = ev.parse_arguments(["--no-extra-cases", "--show-failures", "1"])
        cases = [ev.Case(category="brazilian", input="a is b", expected="a are b")]
        payload = ev.build_payload(self.reports(), cases, args)
        encoded = json.dumps(payload)
        self.assertIn("rules-only", encoded)
        self.assertEqual(payload["corpus"]["cases"], 1)
        self.assertEqual(payload["models"][0]["backend"], "cli")
        self.assertGreaterEqual(len(payload["models"][0]["failures"]), 1)


class EntryPointTests(unittest.TestCase):
    def fake_binary(self, directory: Path, body: str) -> Path:
        path = directory / "mend"
        path.write_text("#!/bin/sh\n" + body, encoding="utf-8")
        path.chmod(path.stat().st_mode | stat.S_IEXEC)
        return path

    def corpus(self, directory: Path) -> Path:
        corpus = directory / "corpus"
        corpus.mkdir()
        write_toml(
            corpus,
            "brazilian.toml",
            """
            [[case]]
            input = "i recieve teh file"
            expected = "i receive the file"
            """,
        )
        return corpus

    def test_no_cases_exits_two(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            stream = io.StringIO()
            with redirect_stderr(stream):
                code = ev.main(
                    ["--corpus-dir", str(directory / "absent"), "--no-extra-cases"]
                )
        self.assertEqual(code, 2)
        self.assertIn("no cases", stream.getvalue())

    def test_full_run_writes_json(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            corpus = self.corpus(directory)
            binary = self.fake_binary(
                directory,
                'cat > /dev/null\n'
                'printf \'1:3 Spelling[SpellCheck] "recieve" -> receive  (Spelling.)\\n\'\n'
                'printf \'1:11 Typo[The] "teh" -> the  (Article.)\\n\'\n'
                "exit 1\n",
            )
            target = directory / "results" / "bench.json"
            stream = io.StringIO()
            with redirect_stdout(stream):
                code = ev.main(
                    [
                        "--corpus-dir",
                        str(corpus),
                        "--no-extra-cases",
                        "--mend-bin",
                        str(binary),
                        "--models",
                        "rules-only",
                        "--json-out",
                        str(target),
                    ]
                )
            self.assertEqual(code, 0)
            payload = json.loads(target.read_text(encoding="utf-8"))
        self.assertEqual(payload["corpus"]["cases"], 1)
        self.assertEqual(payload["models"][0]["model"], "rules-only")
        self.assertEqual(payload["models"][0]["summary"]["exact"], 1)
        self.assertIn("Caught %", stream.getvalue())

    def test_unknown_model_exits_two(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            corpus = self.corpus(directory)
            stream = io.StringIO()
            with redirect_stderr(stream):
                code = ev.main(
                    [
                        "--corpus-dir",
                        str(corpus),
                        "--no-extra-cases",
                        "--models",
                        "not-a-model",
                    ]
                )
        self.assertEqual(code, 2)
        self.assertIn("unknown model", stream.getvalue())

    def test_broken_binary_exits_two(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            corpus = self.corpus(directory)
            binary = self.fake_binary(directory, "echo 'mend: broke' >&2\nexit 3\n")
            with redirect_stderr(io.StringIO()), redirect_stdout(io.StringIO()):
                code = ev.main(
                    [
                        "--corpus-dir",
                        str(corpus),
                        "--no-extra-cases",
                        "--mend-bin",
                        str(binary),
                    ]
                )
        self.assertEqual(code, 2)

    def test_jsonl_suite_replaces_the_corpus(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            binary = self.fake_binary(
                directory,
                'cat > /dev/null\n'
                'printf \'1:3 Spelling[SpellCheck] "recieve" -> receive  (Spelling.)\\n\'\n'
                "exit 1\n",
            )
            suite = directory / "eval_jfleg.jsonl"
            suite.write_text(
                '{"input": "i recieve teh file", "target": "i receive the file"}\n',
                encoding="utf-8",
            )
            target = directory / "suite.json"
            stream = io.StringIO()
            with redirect_stdout(stream):
                code = ev.main(
                    [
                        "--no-default-corpus",
                        "--jsonl-suite",
                        f"jfleg={suite}",
                        "--mend-bin",
                        str(binary),
                        "--models",
                        "rules-only",
                        "--json-out",
                        str(target),
                    ]
                )
            payload = json.loads(target.read_text(encoding="utf-8"))
        self.assertEqual(code, 0)
        self.assertIn("Scores by suite", stream.getvalue())
        self.assertEqual(payload["corpus"]["cases"], 0)
        self.assertEqual(payload["suites"][0]["name"], "jfleg")
        self.assertEqual(payload["suites"][0]["cases"], 1)

    def test_bad_suite_spec_exits_two(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            stream = io.StringIO()
            with redirect_stderr(stream):
                code = ev.main(
                    ["--no-default-corpus", "--jsonl-suite", "not-a-spec"]
                )
        self.assertEqual(code, 2)
        self.assertIn("NAME=PATH", stream.getvalue())

    def test_no_cases_without_the_corpus_exits_two(self):
        stream = io.StringIO()
        with redirect_stderr(stream):
            code = ev.main(["--no-default-corpus"])
        self.assertEqual(code, 2)
        self.assertIn("no cases", stream.getvalue())


class MendConfigTests(unittest.TestCase):
    def write_config(self, directory: Path, document) -> Path:
        path = directory / ev.MEND_CONFIG
        body = document if isinstance(document, str) else json.dumps(document)
        path.write_text(body, encoding="utf-8")
        return path

    def test_missing_config_is_empty(self):
        with tempfile.TemporaryDirectory() as workspace:
            self.assertEqual(ev.load_mend_config(Path(workspace)), {})

    def test_config_is_read_and_applied(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            self.write_config(
                directory,
                {"prefix": "gec: ", "gate_threshold": 0.3, "use_kv_cache": False},
            )
            settings = ev.resolve_onnx_settings(directory)
        self.assertEqual(settings.prefix, "gec: ")
        self.assertAlmostEqual(settings.gate_threshold, 0.3)
        self.assertFalse(settings.use_kv_cache)

    def test_defaults_without_a_config(self):
        with tempfile.TemporaryDirectory() as workspace:
            settings = ev.resolve_onnx_settings(Path(workspace))
        self.assertEqual(settings.prefix, ev.DEFAULT_PREFIX)
        self.assertIsNone(settings.gate_threshold)
        self.assertTrue(settings.use_kv_cache)

    def test_cli_overrides_the_config(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            self.write_config(
                directory,
                {"prefix": "gec: ", "gate_threshold": 0.3, "use_kv_cache": True},
            )
            settings = ev.resolve_onnx_settings(
                directory, prefix="fix: ", gate_threshold=0.5, use_kv_cache=False
            )
        self.assertEqual(settings.prefix, "fix: ")
        self.assertAlmostEqual(settings.gate_threshold, 0.5)
        self.assertFalse(settings.use_kv_cache)

    def test_broken_config_is_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            self.write_config(directory, "{not json")
            with self.assertRaises(ev.EvalError):
                ev.load_mend_config(directory)

    def test_config_must_be_an_object(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            self.write_config(directory, [1, 2])
            with self.assertRaises(ev.EvalError):
                ev.resolve_onnx_settings(directory)

    def test_prefix_must_be_a_string(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            self.write_config(directory, {"prefix": 7})
            with self.assertRaises(ev.EvalError):
                ev.resolve_onnx_settings(directory)

    def test_non_numeric_threshold_is_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            self.write_config(directory, {"gate_threshold": "high"})
            with self.assertRaises(ev.EvalError):
                ev.resolve_onnx_settings(directory)

    def test_threshold_outside_the_unit_range_is_rejected(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            for value in (-0.1, 1.5):
                with self.assertRaises(ev.EvalError):
                    ev.resolve_onnx_settings(directory, gate_threshold=value)


class GateSkipTests(unittest.TestCase):
    def test_probability_is_a_sigmoid(self):
        self.assertAlmostEqual(ev.gate_probability(0.0), 0.5)
        self.assertAlmostEqual(ev.gate_probability(2.0), 0.8807970779778823)
        self.assertAlmostEqual(ev.gate_probability(-2.0), 0.11920292202211755)

    def test_probability_does_not_overflow(self):
        self.assertEqual(ev.gate_probability(-1000.0), 0.0)
        self.assertAlmostEqual(ev.gate_probability(1000.0), 1.0)

    def test_skip_decision(self):
        self.assertTrue(ev.should_skip(0.2, 0.35))
        self.assertFalse(ev.should_skip(0.35, 0.35))
        self.assertFalse(ev.should_skip(0.6, 0.35))

    def test_missing_threshold_never_skips(self):
        self.assertFalse(ev.should_skip(0.01, None))
        self.assertFalse(ev.should_skip(None, 0.35))

    def test_gate_line_reports_the_share(self):
        line = ev.gate_line(
            {"present": True, "threshold": 0.35, "skipped": 3, "encoded": 10, "skip_pct": 30.0}
        )
        self.assertIn("30.0%", line)
        self.assertIn("threshold 0.35", line)
        self.assertIn("3 of 10", line)

    def test_gate_line_without_a_threshold(self):
        line = ev.gate_line({"present": True, "threshold": None, "encoded": 4})
        self.assertIn("no threshold", line)

    def test_no_gate_means_no_line(self):
        self.assertIsNone(ev.gate_line(None))
        self.assertIsNone(ev.gate_line({"present": False, "encoded": 3}))

    def test_describe_gate_counts_the_skips(self):
        model = types.SimpleNamespace(
            has_gate=True,
            gate_threshold=0.4,
            cached_session=None,
            stats={
                "encodes": 4,
                "gate_skips": 1,
                "plain_steps": 8,
                "cache_steps": 0,
                "gate_probability": 2.0,
            },
        )
        gate = ev.describe_gate(model)
        self.assertTrue(gate["present"])
        self.assertEqual(gate["skipped"], 1)
        self.assertAlmostEqual(gate["skip_pct"], 25.0)
        self.assertAlmostEqual(gate["mean_probability"], 0.5)
        self.assertNotIn("cache_steps", gate)

    def test_describe_gate_mentions_the_cache_when_used(self):
        model = types.SimpleNamespace(
            has_gate=False,
            gate_threshold=None,
            cached_session=object(),
            stats={"encodes": 2, "gate_skips": 0, "plain_steps": 2, "cache_steps": 40},
        )
        gate = ev.describe_gate(model)
        self.assertEqual(gate["cache_steps"], 40)
        self.assertNotIn("mean_probability", gate)


class KvCacheTests(unittest.TestCase):
    def test_present_names_cover_four_entries_per_layer(self):
        names = ev.decoder_present_names(2)
        self.assertEqual(len(names), 8)
        self.assertEqual(names[0], "present.0.decoder.key")
        self.assertEqual(names[1], "present.0.decoder.value")
        self.assertEqual(names[2], "present.0.encoder.key")
        self.assertEqual(names[3], "present.0.encoder.value")
        self.assertEqual(names[-1], "present.1.encoder.value")

    def test_past_names_mirror_the_present_names(self):
        self.assertEqual(
            ev.decoder_past_names(3),
            [name.replace(ev.PRESENT, ev.PAST) for name in ev.decoder_present_names(3)],
        )
        self.assertEqual(ev.decoder_past_names(1)[0], "past_key_values.0.decoder.key")

    def test_layer_count_from_names(self):
        self.assertEqual(ev.cached_layer_count(ev.decoder_present_names(6)), 6)
        self.assertEqual(ev.cached_layer_count(["logits", "present.0.decoder.key"]), 1)
        self.assertEqual(ev.cached_layer_count(["logits"]), 0)
        self.assertEqual(ev.cached_layer_count([]), 0)

    def test_past_from_present_renames_and_drops_logits(self):
        present = {
            "logits": "logits",
            "present.0.decoder.key": "dk",
            "present.0.encoder.value": "ev",
        }
        past = ev.past_from_present(present, 1)
        self.assertEqual(past["past_key_values.0.decoder.key"], "dk")
        self.assertEqual(past["past_key_values.0.encoder.value"], "ev")
        self.assertNotIn("logits", past)

    def test_merge_past_keeps_the_encoder_entries(self):
        previous = {"past_key_values.0.encoder.key": "old encoder key"}
        present = {
            "logits": "logits",
            "present.0.decoder.key": "new decoder key",
        }
        merged = ev.merge_past(previous, present, 1)
        self.assertEqual(merged["past_key_values.0.decoder.key"], "new decoder key")
        self.assertEqual(
            merged["past_key_values.0.encoder.key"], "old encoder key"
        )

    def test_step_feeds_maps_the_three_step_zero_inputs(self):
        feeds = ev.step_feeds(
            ["encoder_attention_mask", "input_ids", "encoder_hidden_states"],
            "steps",
            "mask",
            "hidden",
        )
        self.assertEqual(
            feeds,
            {
                "encoder_attention_mask": "mask",
                "input_ids": "steps",
                "encoder_hidden_states": "hidden",
            },
        )

    def test_step_feeds_requires_the_cache_it_is_asked_for(self):
        with self.assertRaises(ev.EvalError):
            ev.step_feeds(["input_ids", "past_key_values.0.decoder.key"], "s", "m", "h")
        feeds = ev.step_feeds(
            ["input_ids", "past_key_values.0.decoder.key"],
            "steps",
            "mask",
            "hidden",
            past={"past_key_values.0.decoder.key": "cached"},
        )
        self.assertEqual(feeds["past_key_values.0.decoder.key"], "cached")

    def test_unknown_inputs_are_rejected(self):
        with self.assertRaises(ev.EvalError):
            ev.step_feeds(["mystery"], "s", "m", "h")
        with self.assertRaises(ev.EvalError):
            ev.encoder_feeds(["mystery"], "ids", "mask")

    def test_encoder_feeds_ignores_the_order_of_the_graph(self):
        feeds = ev.encoder_feeds(["attention_mask", "input_ids"], "ids", "mask")
        self.assertEqual(feeds, {"attention_mask": "mask", "input_ids": "ids"})


class JsonlSuiteTests(unittest.TestCase):
    def write_suite(self, directory: Path, name: str, rows: list[dict]) -> Path:
        path = directory / name
        path.write_text(
            "".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8"
        )
        return path

    def test_suite_spec_is_split(self):
        self.assertEqual(
            ev.parse_suite_spec("jfleg=/tmp/a.jsonl"), ("jfleg", Path("/tmp/a.jsonl"))
        )

    def test_suite_spec_needs_both_halves(self):
        for raw in ("jfleg", "=/tmp/a.jsonl", "jfleg="):
            with self.assertRaises(ev.EvalError):
                ev.parse_suite_spec(raw)

    def test_rows_become_cases(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            path = self.write_suite(
                directory,
                "eval_jfleg.jsonl",
                [
                    {"input": "i recieve teh file", "target": "i receive the file"},
                    {"input": "he died yesterday", "target": "he died yesterday"},
                    {"input": "only an input"},
                ],
            )
            cases = ev.load_jsonl_suite("jfleg", path)
        self.assertEqual([case.category for case in cases], ["jfleg"] * 3)
        self.assertEqual([case.suite for case in cases], ["jfleg"] * 3)
        self.assertFalse(cases[0].clean)
        self.assertTrue(cases[1].clean)
        self.assertTrue(cases[2].clean)
        self.assertEqual(cases[0].source, str(path))

    def test_missing_file_is_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            with self.assertRaises(ev.EvalError):
                ev.load_jsonl_suite("jfleg", Path(workspace) / "absent.jsonl")

    def test_empty_suite_is_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            path = directory / "empty.jsonl"
            path.write_text("\n\n", encoding="utf-8")
            with self.assertRaises(ev.EvalError) as raised:
                ev.load_jsonl_suite("jfleg", path)
        self.assertIn("no cases", str(raised.exception))

    def test_broken_line_reports_its_number(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            path = directory / "broken.jsonl"
            path.write_text('{"input": "fine"}\n{"input": \n', encoding="utf-8")
            with self.assertRaises(ev.EvalError) as raised:
                ev.load_jsonl_suite("jfleg", path)
        self.assertIn(":2:", str(raised.exception))

    def test_row_without_input_is_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            path = directory / "bad.jsonl"
            path.write_text('{"target": "x"}\n', encoding="utf-8")
            with self.assertRaises(ev.EvalError):
                ev.load_jsonl_suite("jfleg", path)

    def test_target_must_be_a_string(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            path = directory / "bad.jsonl"
            path.write_text('{"input": "x", "target": 3}\n', encoding="utf-8")
            with self.assertRaises(ev.EvalError):
                ev.load_jsonl_suite("jfleg", path)

    def test_load_suites_keeps_the_names_in_order(self):
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            first = self.write_suite(directory, "a.jsonl", [{"input": "a line"}])
            second = self.write_suite(directory, "b.jsonl", [{"input": "b line"}])
            cases, names = ev.load_suites(
                [f"jfleg={first}", f"wi_locness={second}"]
            )
        self.assertEqual(names, ["jfleg", "wi_locness"])
        self.assertEqual([case.suite for case in cases], ["jfleg", "wi_locness"])


class SuiteReportingTests(unittest.TestCase):
    def reports(self) -> list[ev.ModelReport]:
        outcomes = []
        for name, text, expected in [
            ("jfleg", "the people is happy", "the people are happy"),
            ("jfleg", "he died yesterday", "he died yesterday"),
            ("wi_locness", "i recieve teh file", "i receive the file"),
        ]:
            case = ev.Case(category=name, input=text, expected=expected, suite=name)
            issues = [] if case.clean else ev.issues_from_edit(text, expected)
            outcomes.append(ev.score_case(case, issues, elapsed_ms=5.0))
        return [
            ev.ModelReport(
                name="onnx:test",
                backend="onnx",
                outcomes=outcomes,
                gate={"present": True, "threshold": 0.35, "skipped": 1, "encoded": 3, "skip_pct": 33.333},
            )
        ]

    def test_gate_column_appears_when_a_gate_is_reported(self):
        stream = io.StringIO()
        ev.report(self.reports(), show_failures=0, out=stream)
        self.assertIn("Gate skip %", stream.getvalue())
        self.assertIn("33.3", stream.getvalue())
        self.assertIn("gate: skipped 33.3%", stream.getvalue())

    def test_gate_column_is_absent_without_a_gate(self):
        reports = self.reports()
        reports[0].gate = None
        stream = io.StringIO()
        ev.report(reports, show_failures=0, out=stream)
        self.assertNotIn("Gate skip %", stream.getvalue())

    def test_suite_table_lists_every_suite(self):
        stream = io.StringIO()
        ev.report(
            self.reports(),
            show_failures=0,
            out=stream,
            suites=["jfleg", "wi_locness"],
        )
        output = stream.getvalue()
        self.assertIn("Scores by suite", output)
        self.assertIn("jfleg", output)
        self.assertIn("wi_locness", output)
        self.assertIn("Suite", output)

    def test_suite_summary_ignores_other_suites(self):
        report = self.reports()[0]
        summary = report.suite_summary("jfleg")
        self.assertEqual(summary["cases"], 2)
        self.assertIsNone(report.suite_summary("absent"))
        self.assertEqual(list(report.suite_rows(["jfleg"])), ["jfleg"])

    def test_payload_carries_suites_and_gate(self):
        args = ev.parse_arguments(["--no-extra-cases"])
        cases = [
            ev.Case(category="jfleg", input="a line", expected="a line", suite="jfleg"),
            ev.Case(category="brazilian", input="b line", expected="b line"),
        ]
        payload = ev.build_payload(self.reports(), cases, args)
        self.assertEqual(payload["corpus"]["cases"], 1)
        self.assertEqual(payload["suites"][0]["name"], "jfleg")
        self.assertEqual(payload["models"][0]["gate"]["skipped"], 1)
        self.assertEqual(payload["models"][0]["suites"]["jfleg"]["cases"], 2)
        json.dumps(payload)


class FakeVector(list):
    def reshape(self, *shape):
        return self


class FakeLogits:
    """Stands in for a logits tensor: `logits[0, -1, :]` and `argmax` only."""

    def __init__(self, row: list[float]) -> None:
        self.row = row

    def __getitem__(self, key):
        return self


class FakeNumpy:
    """The handful of numpy calls the ONNX decoder makes."""

    int64 = "int64"

    @staticmethod
    def array(values, dtype=None):
        return values

    @staticmethod
    def asarray(values):
        return FakeVector(values)

    @staticmethod
    def argmax(logits):
        row = logits.row if isinstance(logits, FakeLogits) else logits
        return int(row.index(max(row)))


class FakeTokenizer:
    def __init__(self, path=None) -> None:
        self.path = path

    @classmethod
    def from_file(cls, path):
        return cls(path)

    def no_padding(self) -> None:
        return None

    def no_truncation(self) -> None:
        return None

    def token_to_id(self, token):
        return {"</s>": 1, "<pad>": 0}.get(token)

    def encode(self, text):
        return types.SimpleNamespace(ids=[5, 6, 7], attention_mask=[1, 1, 1])

    def decode(self, ids, skip_special_tokens=True):
        return " ".join(str(value) for value in ids)


class FakeSession:
    def __init__(self, inputs, outputs, runner) -> None:
        self.inputs = inputs
        self.outputs = outputs
        self.runner = runner
        self.feeds = None

    def get_inputs(self):
        return [types.SimpleNamespace(name=name) for name in self.inputs]

    def get_outputs(self):
        return [types.SimpleNamespace(name=name) for name in self.outputs]

    def run(self, output_names, feeds):
        self.feeds = dict(feeds)
        return self.runner(self.feeds)


class FakeRuntime:
    """Scripted stand in for onnxruntime, good enough to drive the decoder."""

    def __init__(
        self,
        plan=(11, 12, 1),
        gate_logit=-3.0,
        layers=2,
        with_gate=True,
        cached=True,
        cached_layers=None,
    ) -> None:
        self.plan = list(plan)
        self.gate_logit = gate_logit
        self.layers = layers
        self.with_gate = with_gate
        self.cached = cached
        self.cached_layers = layers if cached_layers is None else cached_layers
        self.step = 0
        self.encoder_runs = 0
        self.decoder_runs = 0
        self.cached_runs = 0
        self.sessions: dict[str, FakeSession] = {}

    def self_present_names(self) -> list[str]:
        names = []
        for index in range(self.cached_layers):
            names.extend(
                [
                    f"present.{index}.decoder.key",
                    f"present.{index}.decoder.value",
                ]
            )
        return names

    def next_row(self) -> FakeLogits:
        token = self.plan[min(self.step, len(self.plan) - 1)]
        self.step += 1
        row = [0.0] * 16
        row[token] = 1.0
        return FakeLogits(row)

    def encoder_run(self, feeds):
        self.encoder_runs += 1
        outputs = ["hidden state"]
        if self.with_gate:
            outputs.append([self.gate_logit])
        return outputs

    def decoder_run(self, feeds):
        self.decoder_runs += 1
        present = [f"cache {name}" for name in ev.decoder_present_names(self.layers)]
        return [self.next_row(), *present]

    def cached_run(self, feeds):
        self.cached_runs += 1
        present = [f"cache {name}" for name in self.self_present_names()]
        return [self.next_row(), *present]

    def session(self, name: str) -> FakeSession:
        if name not in self.sessions:
            if name == ev.ENCODER_FILE:
                outputs = ["last_hidden_state"]
                if self.with_gate:
                    outputs.append("needs_edit_logit")
                session = FakeSession(
                    ["input_ids", "attention_mask"], outputs, self.encoder_run
                )
            elif name == ev.DECODER_FILE:
                session = FakeSession(
                    ["encoder_attention_mask", "input_ids", "encoder_hidden_states"],
                    ["logits", *ev.decoder_present_names(self.layers)],
                    self.decoder_run,
                )
            elif name == ev.DECODER_PAST_FILE:
                session = FakeSession(
                    [
                        "encoder_attention_mask",
                        "input_ids",
                        *ev.decoder_past_names(self.cached_layers),
                    ],
                    ["logits", *self.self_present_names()],
                    self.cached_run,
                )
            else:
                session = FakeSession(
                    ["input_ids"], ["logits"], self.decoder_run
                )
            self.sessions[name] = session
        return self.sessions[name]

    def ort(self):
        runtime = self

        class FakeOrt:
            @staticmethod
            def SessionOptions():
                return object()

            @staticmethod
            def InferenceSession(path, sess_options=None, providers=None):
                return runtime.session(Path(path).name)

        return FakeOrt


class OnnxBackendTests(unittest.TestCase):
    """Drive `OnnxSeq2Seq` with a scripted runtime: no onnxruntime needed."""

    def model(
        self,
        runtime: FakeRuntime,
        threshold=None,
        use_kv_cache=True,
        directory: Path | None = None,
    ) -> ev.OnnxSeq2Seq:
        workspace = directory or Path(self.enterContext(tempfile.TemporaryDirectory()))
        for name in (ev.ENCODER_FILE, ev.DECODER_FILE, ev.TOKENIZER_FILE):
            (workspace / name).write_bytes(b"stub")
        if runtime.cached:
            (workspace / ev.DECODER_PAST_FILE).write_bytes(b"stub")
        self.addCleanup(setattr, ev, "onnx_runtime_modules", ev.onnx_runtime_modules)
        ev.onnx_runtime_modules = lambda: (FakeNumpy, runtime.ort(), FakeTokenizer)
        return ev.OnnxSeq2Seq(
            workspace, gate_threshold=threshold, use_kv_cache=use_kv_cache
        )

    def test_cached_decode_uses_step_zero_then_the_cache(self):
        runtime = FakeRuntime(plan=(11, 12, 1))
        model = self.model(runtime)
        self.assertIsNotNone(model.cached_session)
        self.assertEqual(model.num_layers, 2)
        self.assertEqual(model.fix("any sentence"), "11 12")
        self.assertEqual(runtime.decoder_runs, 1)
        self.assertEqual(runtime.cached_runs, 2)
        self.assertEqual(model.stats["plain_steps"], 1)
        self.assertEqual(model.stats["cache_steps"], 2)

    def test_decode_without_a_cache_file(self):
        runtime = FakeRuntime(plan=(11, 12, 1), cached=False)
        model = self.model(runtime)
        self.assertIsNone(model.cached_session)
        self.assertEqual(model.fix("any sentence"), "11 12")
        self.assertEqual(runtime.cached_runs, 0)
        self.assertEqual(model.stats["plain_steps"], 3)

    def test_cache_can_be_switched_off(self):
        runtime = FakeRuntime(plan=(11, 12, 1))
        model = self.model(runtime, use_kv_cache=False)
        self.assertIsNone(model.cached_session)
        self.assertEqual(model.fix("any sentence"), "11 12")
        self.assertEqual(runtime.cached_runs, 0)

    def test_gate_skips_the_decoder_entirely(self):
        runtime = FakeRuntime(plan=(11, 12, 1), gate_logit=-4.0)
        model = self.model(runtime, threshold=0.35)
        self.assertEqual(model.fix("already fine"), "already fine")
        self.assertEqual(runtime.decoder_runs, 0)
        self.assertEqual(runtime.cached_runs, 0)
        gate = ev.describe_gate(model)
        self.assertTrue(gate["present"])
        self.assertEqual(gate["skipped"], 1)
        self.assertAlmostEqual(gate["skip_pct"], 100.0)

    def test_gate_lets_errors_through(self):
        runtime = FakeRuntime(plan=(11, 12, 1), gate_logit=4.0)
        model = self.model(runtime, threshold=0.35)
        self.assertEqual(model.fix("needs work"), "11 12")
        gate = ev.describe_gate(model)
        self.assertEqual(gate["skipped"], 0)

    def test_no_threshold_means_no_skipping(self):
        runtime = FakeRuntime(plan=(11, 12, 1), gate_logit=-4.0)
        model = self.model(runtime, threshold=None)
        self.assertEqual(model.fix("already fine"), "11 12")
        self.assertEqual(model.stats["gate_skips"], 0)
        self.assertTrue(ev.describe_gate(model)["present"])

    def test_encoder_without_a_gate_output(self):
        runtime = FakeRuntime(plan=(11, 12, 1), with_gate=False)
        model = self.model(runtime, threshold=0.35)
        self.assertFalse(model.has_gate)
        self.assertEqual(model.fix("any sentence"), "11 12")
        self.assertEqual(model.stats["gate_skips"], 0)

    def test_inconsistent_layer_counts_are_rejected(self):
        runtime = FakeRuntime(layers=2, cached_layers=4)
        with self.assertRaises(ev.EvalError) as raised:
            self.model(runtime)
        self.assertIn("inconsistent", str(raised.exception))

    def test_missing_files_are_reported(self):
        with tempfile.TemporaryDirectory() as workspace:
            runtime = FakeRuntime()
            self.addCleanup(
                setattr, ev, "onnx_runtime_modules", ev.onnx_runtime_modules
            )
            ev.onnx_runtime_modules = lambda: (FakeNumpy, runtime.ort(), FakeTokenizer)
            with self.assertRaises(ev.EvalError) as raised:
                ev.OnnxSeq2Seq(Path(workspace))
        self.assertIn("missing", str(raised.exception))

    def test_evaluate_onnx_reads_the_config_and_reports_the_gate(self):
        runtime = FakeRuntime(plan=(11, 12, 1), gate_logit=-4.0)
        with tempfile.TemporaryDirectory() as workspace:
            directory = Path(workspace)
            model = self.model(runtime, directory=directory)
            self.assertIsNotNone(model)
            (directory / ev.MEND_CONFIG).write_text(
                json.dumps({"prefix": "gec: ", "gate_threshold": 0.35}),
                encoding="utf-8",
            )
            cases = [
                ev.Case(category="jfleg", input="a b c", expected="a b d", suite="jfleg")
            ]
            stats: dict = {}
            outcomes = ev.evaluate_onnx(cases, directory, stats=stats)
        self.assertEqual(len(outcomes), 1)
        self.assertEqual(stats["skipped"], 1)
        self.assertEqual(outcomes[0].reconstructed, "a b c")
        self.assertEqual(outcomes[0].suite, "jfleg")


class LazyImportTests(unittest.TestCase):
    def test_importing_the_script_does_not_pull_in_onnxruntime(self):
        script = Path(ev.__file__).resolve()
        code = (
            "import sys; "
            f"sys.path.insert(0, {str(script.parent)!r}); "
            "import eval_model; "
            "print('onnxruntime' in sys.modules, 'tokenizers' in sys.modules)"
        )
        completed = subprocess.run(
            [sys.executable, "-c", code], capture_output=True, text=True, timeout=120
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stdout.strip(), "False False")


if __name__ == "__main__":
    unittest.main()
