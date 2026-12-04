"""Tests for the synthetic dataset builder."""

import contextlib
import io
import json
import random
import sys
import tempfile
import unittest
from collections import Counter
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import build_dataset as builder


REPO_ROOT = Path(__file__).resolve().parents[2]
REFERENCE_WORDS = builder.load_word_lists(REPO_ROOT)

POOL = [
    "We have more then one option today.",
    "The weather is nice this week.",
    "I need to write the docs tonight.",
    "Please send the report to the team.",
    "I need more information about it.",
    "It depends on the feedback from users.",
    "We discussed the plan already.",
    "Everyone is ready to ship.",
    "Yesterday I went to the office.",
    "I saw him two days ago.",
    "losing weight is hard work.",
    "we should ship this soon btw",
    "the api returns a json payload",
    "She talks to the client daily.",
    "I think we are late again.",
    "This sentence has no obvious problems in it.",
    "The build broke after the merge.",
    "We tried to fix the bug yesterday.",
    "They met at the cafe near work.",
    "The tests are green on main.",
]


class WordListFixture:
    """Build a throwaway repo shaped like the real one."""

    def __init__(self, confusions, abbreviations, dev_tools, contractions):
        self.confusions = confusions
        self.abbreviations = abbreviations
        self.dev_tools = dev_tools
        self.contractions = contractions

    def __enter__(self):
        self.temp = tempfile.TemporaryDirectory()
        root = Path(self.temp.name)
        words_dir = root / "crates" / "mend-core" / "words"
        words_dir.mkdir(parents=True)
        (words_dir / "confusions.txt").write_text(self.confusions, encoding="utf-8")
        (words_dir / "abbreviations.txt").write_text(self.abbreviations, encoding="utf-8")
        (words_dir / "dev-tools.txt").write_text(self.dev_tools, encoding="utf-8")
        (words_dir / "contractions.txt").write_text(self.contractions, encoding="utf-8")
        return root

    def __exit__(self, *_exc):
        self.temp.cleanup()
        return False


class TestLoadWordLists(unittest.TestCase):
    def test_loads_the_repo_word_lists(self):
        words = builder.load_word_lists(REPO_ROOT)
        self.assertGreater(len(words.confusions), 100)
        self.assertIn("than", words.confusions["then"])
        self.assertIn("then", words.confusions["than"])
        self.assertIn("btw", words.abbreviations)
        self.assertIn("api", words.dev_tools)
        self.assertIn("dont", words.contractions)

    def test_confusion_groups_exclude_the_word_itself(self):
        for word, alternatives in REFERENCE_WORDS.confusions.items():
            self.assertNotIn(word, alternatives)
            self.assertTrue(alternatives, f"{word} has no alternatives")
            for alternative in alternatives:
                self.assertIn(word, REFERENCE_WORDS.confusions[alternative])

    def test_reads_and_filters_a_fixture_repo(self):
        with WordListFixture(
            confusions="# a comment\nthen,than\n\ndie,dye\nsolo\n",
            abbreviations="btw\n# note\n\nAFK\n",
            dev_tools="api\n",
            contractions="dont\n",
        ) as root:
            words = builder.load_word_lists(root)
        self.assertEqual(words.confusions["then"], ["than"])
        self.assertEqual(words.confusions["die"], ["dye"])
        self.assertNotIn("solo", words.confusions)
        self.assertEqual(words.abbreviations, {"btw", "afk"})
        self.assertEqual(words.dev_tools, {"api"})
        self.assertEqual(words.contractions, {"dont"})

    def test_missing_files_give_empty_lists(self):
        with tempfile.TemporaryDirectory() as temp:
            words = builder.load_word_lists(Path(temp))
        self.assertEqual(words.confusions, {})
        self.assertEqual(words.abbreviations, set())
        self.assertEqual(words.dev_tools, set())
        self.assertEqual(words.contractions, set())


class TestHasConfusionWord(unittest.TestCase):
    def test_finds_a_standalone_confusion_word(self):
        self.assertTrue(builder.has_confusion_word("We have more then one option.", REFERENCE_WORDS))

    def test_ignores_identifiers_and_code(self):
        for text in (
            "the lose_count value is broken",
            "the lose-count value is broken",
            "see then.value in the config",
            "run `then` before the check",
            "open https://then.example.com today",
        ):
            with self.subTest(text=text):
                self.assertFalse(builder.has_confusion_word(text, REFERENCE_WORDS))

    def test_plain_sentence_has_no_candidates(self):
        self.assertFalse(
            builder.has_confusion_word("the meeting starts at nine", REFERENCE_WORDS)
        )


class TestCorruptHomophone(unittest.TestCase):
    def test_swaps_lowercase_keeping_case(self):
        rng = random.Random(1)
        result = builder.corrupt_homophone("We have more then one option.", REFERENCE_WORDS, rng)
        self.assertEqual(result, "We have more than one option.")

    def test_preserves_title_and_uppercase(self):
        rng = random.Random(1)
        self.assertEqual(
            builder.corrupt_homophone("Then we left the office early.", REFERENCE_WORDS, rng),
            "Than we left the office early.",
        )
        self.assertEqual(
            builder.corrupt_homophone("THEN we left the office early.", REFERENCE_WORDS, rng),
            "THAN we left the office early.",
        )

    def test_skips_backticks_and_urls(self):
        rng = random.Random(1)
        self.assertIsNone(
            builder.corrupt_homophone("The `then` branch is confusing.", REFERENCE_WORDS, rng)
        )
        self.assertIsNone(
            builder.corrupt_homophone(
                "Check https://then.example.com for the docs.", REFERENCE_WORDS, rng
            )
        )

    def test_returns_none_without_candidates(self):
        rng = random.Random(1)
        self.assertIsNone(
            builder.corrupt_homophone("Nothing suspicious in this sentence.", REFERENCE_WORDS, rng)
        )

    def test_changes_exactly_one_word(self):
        text = "We should write the whole thing before the weather turns."
        for seed in range(20):
            rng = random.Random(seed)
            corrupted = builder.corrupt_homophone(text, REFERENCE_WORDS, rng)
            self.assertIsNotNone(corrupted)
            before = text.split()
            after = corrupted.split()
            self.assertEqual(len(before), len(after))
            self.assertEqual(sum(1 for a, b in zip(before, after) if a != b), 1)

    def test_corruption_is_always_a_real_confusion_swap(self):
        text = "We have more then one option today."
        rng = random.Random(7)
        corrupted = builder.corrupt_homophone(text, REFERENCE_WORDS, rng)
        self.assertIn("than", corrupted.lower().split())
        self.assertNotIn("then", corrupted.lower().split())


class TestCorruptGrammar(unittest.TestCase):
    def corrupt(self, text, seed=0):
        return builder.corrupt_grammar(text, random.Random(seed))

    def test_uncountable_plurals(self):
        expected = {
            "information": "informations",
            "advice": "advices",
            "feedback": "feedbacks",
            "equipment": "equipments",
            "software": "softwares",
            "homework": "homeworks",
        }
        for word, plural in expected.items():
            with self.subTest(word=word):
                text = f"We need more {word} for the team."
                self.assertEqual(self.corrupt(text), f"We need more {plural} for the team.")

    def test_calque_slips(self):
        cases = {
            "It depends on the weather.": "It depends of the weather.",
            "Are you waiting for the bus?": "Are you waiting the bus?",
            "Please explain to me the setup.": "Please explain me the setup.",
            "Maria is married to John.": "Maria is married with John.",
            "On the weekend we rest.": "In the weekend we rest.",
            "Don't forget to focus on the tests.": "Don't forget to focus in the tests.",
            "Ask a question at the end.": "Make a question at the end.",
            "We discussed the plan already.": "We discussed about the plan already.",
            "We need to go home now.": "We need to go to home now.",
            "Thinking of you today.": "Thinking in you today.",
        }
        for text, expected in cases.items():
            with self.subTest(text=text):
                self.assertEqual(self.corrupt(text), expected)

    def test_subject_verb_agreement_slips(self):
        cases = {
            "Everyone is ready to ship.": "Everyone are ready to ship.",
            "Everybody is welcome here.": "Everybody are welcome here.",
            "She doesn't like the change.": "She don't like the change.",
            "It doesn't work on windows.": "It don't work on windows.",
            "I have two cats at home.": "I has two cats at home.",
        }
        for text, expected in cases.items():
            with self.subTest(text=text):
                self.assertEqual(self.corrupt(text), expected)

    def test_past_tense_drift_after_a_time_anchor(self):
        self.assertEqual(
            self.corrupt("Yesterday I went to the office."), "Yesterday I go to the office."
        )
        self.assertEqual(self.corrupt("I saw him two days ago."), "I see him two days ago.")
        self.assertEqual(
            self.corrupt("I talked to her last week."), "I talk to her last week."
        )

    def test_past_tense_is_left_alone_without_an_anchor(self):
        self.assertIsNone(self.corrupt("I went to the office and talked to her."))

    def test_returns_none_when_nothing_matches(self):
        self.assertIsNone(self.corrupt("The cat sat on the mat."))
        self.assertIsNone(self.corrupt(""))

    def test_only_one_slip_is_introduced(self):
        text = "People are waiting for the results."
        allowed = {
            "People is waiting for the results.",
            "People are waiting the results.",
        }
        for seed in range(20):
            with self.subTest(seed=seed):
                self.assertIn(builder.corrupt_grammar(text, random.Random(seed)), allowed)

    def test_skips_code_spans(self):
        self.assertIsNone(self.corrupt("Run `information` before the check."))


class TestLowercaseCasualPair(unittest.TestCase):
    def always(self):
        return mock.patch.multiple(
            builder,
            CASUAL_LOWERCASE_PROBABILITY=1.0,
            CASUAL_DROP_PERIOD_PROBABILITY=0.0,
        )

    def test_never_applies_when_probability_is_zero(self):
        with mock.patch.object(builder, "CASUAL_LOWERCASE_PROBABILITY", 0.0):
            broken, clean = builder.lowercase_casual_pair(
                "I Think Its Broken.", "I Think It Is Broken.", random.Random(1)
            )
        self.assertEqual(broken, "I Think Its Broken.")
        self.assertEqual(clean, "I Think It Is Broken.")

    def test_applies_the_same_casing_to_both_sides(self):
        with self.always():
            broken, clean = builder.lowercase_casual_pair(
                "I Think Its Broken.", "I Think It Is Broken.", random.Random(1)
            )
        self.assertEqual(broken, "i Think Its Broken.")
        self.assertEqual(clean, "i Think It Is Broken.")

    def test_lowercases_standalone_i_and_i_contractions(self):
        with self.always():
            broken, clean = builder.lowercase_casual_pair(
                "I'm late.", "I am late.", random.Random(1)
            )
        self.assertEqual(broken, "i'm late.")
        self.assertEqual(clean, "i am late.")

    def test_keeps_proper_nouns_on_both_sides(self):
        with self.always():
            broken, clean = builder.lowercase_casual_pair(
                "I met Ana in Sao Paulo.", "I met Ana in Sao Paulo.", random.Random(1)
            )
        self.assertEqual(broken, "i met Ana in Sao Paulo.")
        self.assertEqual(clean, "i met Ana in Sao Paulo.")

    def test_drops_the_trailing_period_on_both_sides(self):
        with mock.patch.multiple(
            builder,
            CASUAL_LOWERCASE_PROBABILITY=1.0,
            CASUAL_DROP_PERIOD_PROBABILITY=1.0,
        ):
            broken, clean = builder.lowercase_casual_pair(
                "I went home.", "I went home today.", random.Random(1)
            )
        self.assertEqual(broken, "i went home")
        self.assertEqual(clean, "i went home today")

    def test_leaves_empty_strings_alone(self):
        broken, clean = builder.lowercase_casual_pair("", "text here", random.Random(1))
        self.assertEqual((broken, clean), ("", "text here"))

    def test_preserves_leading_all_caps_acronyms(self):
        with self.always():
            broken, clean = builder.lowercase_casual_pair(
                "VLC is great. [TOMT] Nice movie.", "VLC is great. [TOMT] Nice movie.", random.Random(1)
            )
        self.assertEqual(broken, "VLC is great. [TOMT] Nice movie.")
        self.assertEqual(clean, "VLC is great. [TOMT] Nice movie.")


class TestVerifyPair(unittest.TestCase):
    def test_accepts_identity_pairs(self):
        self.assertTrue(
            builder.verify_pair("I think it is fine.", "I think it is fine.", REFERENCE_WORDS)
        )

    def test_rejects_empty_strings(self):
        self.assertFalse(builder.verify_pair("", "I think it is fine.", REFERENCE_WORDS))
        self.assertFalse(builder.verify_pair("I think it is fine.", "   ", REFERENCE_WORDS))

    def test_rejects_em_dashes(self):
        self.assertFalse(
            builder.verify_pair("I think \u2014 it is fine.", "I think it is fine.", REFERENCE_WORDS)
        )
        self.assertFalse(
            builder.verify_pair("I think it is fine.", "I \u2014 think it is fine.", REFERENCE_WORDS)
        )

    def test_rejects_out_of_range_word_counts(self):
        self.assertFalse(builder.verify_pair("too short", "too short", REFERENCE_WORDS))
        long_sentence = " ".join(["word"] * 81)
        self.assertFalse(builder.verify_pair(long_sentence, long_sentence, REFERENCE_WORDS))
        self.assertTrue(builder.verify_pair("three word line", "three word line", REFERENCE_WORDS))

    def test_rejects_casing_only_diffs(self):
        self.assertFalse(
            builder.verify_pair("I Have A Big Problem", "I have a big problem", REFERENCE_WORDS)
        )

    def test_rejects_punctuation_and_apostrophe_only_diffs(self):
        self.assertFalse(
            builder.verify_pair("Hello, world, again", "Hello world again", REFERENCE_WORDS)
        )
        self.assertFalse(
            builder.verify_pair("I dont know that", "I don't know that", REFERENCE_WORDS)
        )

    def test_accepts_a_single_homophone_swap(self):
        self.assertTrue(
            builder.verify_pair(
                "We have more then one option", "We have more than one option", REFERENCE_WORDS
            )
        )

    def test_honours_max_changed_words(self):
        self.assertTrue(
            builder.verify_pair(
                "We have more then one option",
                "We have more than one option",
                REFERENCE_WORDS,
                max_changed_words=1,
            )
        )
        self.assertFalse(
            builder.verify_pair(
                "the informations are correct",
                "the information is correct",
                REFERENCE_WORDS,
                max_changed_words=1,
            )
        )
        self.assertTrue(
            builder.verify_pair(
                "the informations are correct",
                "the information is correct",
                REFERENCE_WORDS,
                max_changed_words=3,
            )
        )

    def test_rejects_full_sentence_rewrites(self):
        self.assertFalse(
            builder.verify_pair(
                "one two three four five", "alpha beta gamma delta epsilon", REFERENCE_WORDS
            )
        )

    def test_rejects_edits_that_touch_a_dev_tool(self):
        self.assertFalse(
            builder.verify_pair("Call the api twice", "Call the service twice", REFERENCE_WORDS)
        )

    def test_rejects_edits_that_touch_an_abbreviation(self):
        self.assertFalse(
            builder.verify_pair("Please send it btw", "Please send it also", REFERENCE_WORDS)
        )

    def test_allows_confusion_words_that_are_also_dev_tools(self):
        words = builder.WordLists(
            confusions={"api": ["apis"], "apis": ["api"]},
            abbreviations=set(),
            dev_tools={"api", "apis"},
            contractions=set(),
        )
        self.assertTrue(builder.verify_pair("Call the api twice", "Call the apis twice", words))

    def test_accepts_the_documented_history_example(self):
        self.assertTrue(
            builder.verify_pair("I have 25 years.", "I am 25 years old.", REFERENCE_WORDS)
        )


class TestLoadHistoryPairs(unittest.TestCase):
    def write_history(self, entries):
        temp = tempfile.TemporaryDirectory()
        path = Path(temp.name) / "history.jsonl"
        lines = []
        for entry in entries:
            if isinstance(entry, str):
                lines.append(entry)
            else:
                lines.append(json.dumps(entry))
        path.write_text("\n".join(lines) + "\n", encoding="utf-8")
        self.addCleanup(temp.cleanup)
        return path

    def test_folds_applied_entries(self):
        path = self.write_history(
            [
                {
                    "input": "We have more then one option.",
                    "output": "We have more than one option.",
                    "outcome": "applied",
                }
            ]
        )
        pairs = builder.load_history_pairs(path, REFERENCE_WORDS)
        self.assertEqual(
            pairs,
            [
                {
                    "input": "We have more then one option.",
                    "target": "We have more than one option.",
                    "source": "history_applied",
                }
            ],
        )

    def test_keeps_canceled_and_no_issues_entries_as_identity_pairs(self):
        path = self.write_history(
            [
                {"input": "I have 25 years.", "output": None, "outcome": "canceled"},
                {"input": "This is fine as is.", "output": None, "outcome": "no_issues"},
            ]
        )
        pairs = builder.load_history_pairs(path, REFERENCE_WORDS)
        self.assertEqual(len(pairs), 2)
        for pair in pairs:
            self.assertEqual(pair["input"], pair["target"])
            self.assertEqual(pair["source"], "history_kept")

    def test_skips_noisy_lines(self):
        path = self.write_history(
            [
                "not json at all",
                "",
                {"input": "Same text here.", "output": "Same text here.", "outcome": "applied"},
                {"input": "one two three four five", "output": "alpha beta gamma", "outcome": "applied"},
                {"input": "Call the api twice.", "output": "Call the service twice.", "outcome": "applied"},
                {"input": "Broken check text.", "output": None, "outcome": "error"},
                {"input": "", "output": None, "outcome": "no_issues"},
                {"input": "Missing output text.", "outcome": "applied"},
            ]
        )
        self.assertEqual(builder.load_history_pairs(path, REFERENCE_WORDS), [])

    def test_missing_file_gives_no_pairs(self):
        with tempfile.TemporaryDirectory() as temp:
            pairs = builder.load_history_pairs(Path(temp) / "nope.jsonl", REFERENCE_WORDS)
        self.assertEqual(pairs, [])


class TestBuildProgrammaticDataset(unittest.TestCase):
    def test_hits_the_target_and_the_balance(self):
        pairs = builder.build_programmatic_dataset(POOL, REFERENCE_WORDS, target_size=20, seed=42)
        self.assertEqual(len(pairs), 20)
        counts = Counter(pair["source"] for pair in pairs)
        self.assertEqual(counts["identity"], 9)
        self.assertEqual(counts["homophone"], 6)
        self.assertEqual(counts["grammar"], 5)

    def test_every_pair_has_the_expected_shape_and_passes_verification(self):
        pairs = builder.build_programmatic_dataset(POOL, REFERENCE_WORDS, target_size=30, seed=7)
        self.assertTrue(pairs)
        for pair in pairs:
            with self.subTest(pair=pair):
                self.assertEqual(set(pair), {"input", "target", "source"})
                self.assertIn(pair["source"], {"identity", "homophone", "grammar"})
                self.assertTrue(builder.verify_pair(pair["input"], pair["target"], REFERENCE_WORDS))
                self.assertNotIn(builder.EM_DASH, pair["input"])
                self.assertNotIn(builder.EM_DASH, pair["target"])

    def test_inputs_are_unique(self):
        pairs = builder.build_programmatic_dataset(POOL, REFERENCE_WORDS, target_size=40, seed=3)
        inputs = [pair["input"] for pair in pairs]
        self.assertEqual(len(inputs), len(set(inputs)))
        normalized = ["".join(part.lower() for part in text.split()) for text in inputs]
        self.assertEqual(len(normalized), len(set(normalized)))

    def test_same_seed_gives_the_same_dataset(self):
        first = builder.build_programmatic_dataset(POOL, REFERENCE_WORDS, target_size=15, seed=11)
        second = builder.build_programmatic_dataset(POOL, REFERENCE_WORDS, target_size=15, seed=11)
        self.assertEqual(first, second)

    def test_identity_pairs_prioritise_confusion_sentences(self):
        pairs = builder.build_programmatic_dataset(POOL, REFERENCE_WORDS, target_size=9, seed=5)
        identity = [pair for pair in pairs if pair["source"] == "identity"]
        self.assertTrue(identity)
        self.assertTrue(
            builder.has_confusion_word(identity[0]["input"], REFERENCE_WORDS),
            identity[0]["input"],
        )

    def test_drops_duplicates_and_out_of_range_sentences(self):
        filler = " ".join(["filler"] * 81)
        sentences = [
            "We have more then one option.",
            "We have more then one option.",
            "too short",
            filler,
            "",
        ]
        pairs = builder.build_programmatic_dataset(sentences, REFERENCE_WORDS, target_size=5, seed=1)
        self.assertTrue(pairs)
        for pair in pairs:
            self.assertNotIn(pair["input"], {"too short", filler, ""})
            self.assertTrue(3 <= len(pair["input"].split()) <= 80)
        identity_inputs = [pair["input"] for pair in pairs if pair["source"] == "identity"]
        self.assertEqual(len(identity_inputs), 1)
        self.assertEqual(identity_inputs[0].lower().strip("."), "we have more then one option")

    def test_handles_a_zero_or_empty_target(self):
        self.assertEqual(
            builder.build_programmatic_dataset(POOL, REFERENCE_WORDS, target_size=0), []
        )
        self.assertEqual(builder.build_programmatic_dataset([], REFERENCE_WORDS, target_size=5), [])

    def test_small_pool_does_not_hang_or_overshoot(self):
        pairs = builder.build_programmatic_dataset(
            ["We have more then one option."], REFERENCE_WORDS, target_size=50, seed=2
        )
        self.assertLessEqual(len(pairs), 50)
        self.assertTrue(pairs)


class TestCommandLine(unittest.TestCase):
    def run_cli(self, argv):
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = builder.main(argv)
        return code, buffer.getvalue()

    def test_writes_a_jsonl_file_from_sentences_and_history(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            sentences = root / "clean.txt"
            sentences.write_text(
                "# a comment\n" + "\n".join(POOL[:8]) + "\n", encoding="utf-8"
            )
            history = root / "history.jsonl"
            history.write_text(
                json.dumps(
                    {
                        "input": "We have more then one option today.",
                        "output": "We have more than one option today.",
                        "outcome": "applied",
                    }
                )
                + "\n",
                encoding="utf-8",
            )
            output = root / "out" / "dataset.jsonl"

            code, stdout = self.run_cli(
                [
                    "--input-txt",
                    str(sentences),
                    "--history",
                    str(history),
                    "--output-jsonl",
                    str(output),
                    "--target-size",
                    "12",
                    "--seed",
                    "5",
                ]
            )

            self.assertEqual(code, 0)
            self.assertIn("wrote", stdout)
            lines = [line for line in output.read_text(encoding="utf-8").splitlines() if line]
            self.assertTrue(lines)
            pairs = [json.loads(line) for line in lines]
            for pair in pairs:
                self.assertEqual(set(pair), {"input", "target", "source"})
                self.assertNotIn(builder.EM_DASH, pair["input"])
            inputs = [pair["input"] for pair in pairs]
            self.assertEqual(len(inputs), len(set(inputs)))
            sources = {pair["source"] for pair in pairs}
            self.assertIn("history_applied", sources)
            self.assertNotIn("history_kept", sources)

    def test_history_wins_when_a_sentence_appears_in_both_sources(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            sentences = root / "clean.txt"
            sentences.write_text("We have more then one option today.\n", encoding="utf-8")
            history = root / "history.jsonl"
            history.write_text(
                json.dumps(
                    {
                        "input": "We have more then one option today.",
                        "output": "We have more than one option today.",
                        "outcome": "applied",
                    }
                )
                + "\n",
                encoding="utf-8",
            )
            output = root / "dataset.jsonl"

            self.run_cli(
                [
                    "--input-txt",
                    str(sentences),
                    "--history",
                    str(history),
                    "--output-jsonl",
                    str(output),
                    "--target-size",
                    "4",
                ]
            )

            pairs = [
                json.loads(line)
                for line in output.read_text(encoding="utf-8").splitlines()
                if line
            ]
            matching = [pair for pair in pairs if pair["input"] == "We have more then one option today."]
            self.assertEqual(len(matching), 1)
            self.assertEqual(matching[0]["source"], "history_applied")

    def test_needs_at_least_one_source(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaises(SystemExit):
                with contextlib.redirect_stderr(io.StringIO()):
                    builder.main(["--output-jsonl", str(Path(temp) / "out.jsonl")])


class TestSourcesStayPlain(unittest.TestCase):
    def test_neither_file_contains_an_em_dash(self):
        for name in ("build_dataset.py", "test_build_dataset.py"):
            text = (Path(__file__).resolve().parent / name).read_text(encoding="utf-8")
            self.assertNotIn(builder.EM_DASH, text, name)


if __name__ == "__main__":
    unittest.main()
