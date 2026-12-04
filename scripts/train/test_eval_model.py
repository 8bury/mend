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
