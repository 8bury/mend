pub mod view;

use std::ops::Range;

use mend_core::{Issue, apply};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Option(usize),
    Keep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece {
    Kept,
    Removed,
    Inserted,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fragment {
    pub piece: Piece,
    pub text: String,
}

const DIFF_WORDS: usize = 64;

pub fn word_diff(original: &str, replacement: &str) -> Vec<Fragment> {
    let before: Vec<&str> = original.split_whitespace().collect();
    let after: Vec<&str> = replacement.split_whitespace().collect();
    if before.len() > DIFF_WORDS || after.len() > DIFF_WORDS {
        return merged(vec![
            (Piece::Removed, original),
            (Piece::Inserted, replacement),
        ]);
    }
    let mut common = vec![vec![0u16; after.len() + 1]; before.len() + 1];
    for row in (0..before.len()).rev() {
        for column in (0..after.len()).rev() {
            common[row][column] = if before[row] == after[column] {
                common[row + 1][column + 1] + 1
            } else {
                common[row + 1][column].max(common[row][column + 1])
            };
        }
    }
    let mut pieces: Vec<(Piece, &str)> = Vec::with_capacity(before.len() + after.len());
    let (mut row, mut column) = (0, 0);
    while row < before.len() && column < after.len() {
        if before[row] == after[column] {
            pieces.push((Piece::Kept, before[row]));
            row += 1;
            column += 1;
        } else if common[row + 1][column] >= common[row][column + 1] {
            pieces.push((Piece::Removed, before[row]));
            row += 1;
        } else {
            pieces.push((Piece::Inserted, after[column]));
            column += 1;
        }
    }
    pieces.extend(before[row..].iter().map(|word| (Piece::Removed, *word)));
    pieces.extend(after[column..].iter().map(|word| (Piece::Inserted, *word)));
    merged(pieces)
}

fn merged(pieces: Vec<(Piece, &str)>) -> Vec<Fragment> {
    let mut out: Vec<Fragment> = Vec::with_capacity(pieces.len());
    for (piece, text) in pieces {
        if text.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.piece == piece => {
                if !last.text.is_empty() {
                    last.text.push(' ');
                }
                last.text.push_str(text);
            }
            _ => out.push(Fragment {
                piece,
                text: text.to_string(),
            }),
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub range: Range<usize>,
    pub original: String,
    pub options: Vec<String>,
    pub message: String,
    pub kind: String,
    pub spelling: bool,
    pub safe: bool,
    pub choice: Choice,
}

impl Change {
    pub fn new(issue: &Issue) -> Self {
        let options = issue.replacements.clone();
        let preselected = issue
            .preselected()
            .and_then(|with| options.iter().position(|option| option == with));
        Change {
            range: issue.range.clone(),
            original: issue.original.clone(),
            options,
            message: issue.message.clone(),
            kind: issue.kind.name(),
            spelling: issue.kind.is_spelling(),
            safe: preselected.is_some(),
            choice: preselected.map_or(Choice::Keep, Choice::Option),
        }
    }

    pub fn pending(&self) -> bool {
        !self.options.is_empty() && self.choice == Choice::Keep
    }

    pub fn note(&self) -> bool {
        self.options.is_empty()
    }

    pub fn chosen(&self) -> Option<usize> {
        match self.choice {
            Choice::Option(index) => Some(index),
            Choice::Keep => None,
        }
    }

    pub fn replacement(&self) -> Option<&str> {
        self.chosen()
            .and_then(|index| self.options.get(index))
            .map(String::as_str)
    }

    pub fn diff(&self) -> Vec<Fragment> {
        word_diff(&self.original, self.replacement().unwrap_or(""))
    }

    pub fn label(&self) -> &'static str {
        match self.kind.as_str() {
            "Spelling" | "Typo" => "Spelling",
            "Grammar" | "Agreement" | "Miscellaneous" | "WordOrder" => "Grammar",
            "WordChoice" | "Usage" | "Eggcorn" | "Malapropism" => "Word choice",
            "Punctuation" => "Punctuation",
            "BoundaryError" => "Spacing",
            "Capitalization" => "Capitalization",
            _ => "Suggestion",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Escape,
    Tab,
    BackTab,
    Digit(u8),
    Backspace,
    AddWord,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Continue,
    Apply(String),
    Cancel,
    AddWord(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    original: String,
    changes: Vec<Change>,
    focus: usize,
}

impl Review {
    pub fn new(original: impl Into<String>, issues: Vec<Issue>) -> Self {
        let original = original.into();
        let changes: Vec<Change> = issues.iter().map(Change::new).collect();
        let focus = changes.iter().position(Change::pending).unwrap_or(0);
        Review {
            original,
            changes,
            focus,
        }
    }

    pub fn original(&self) -> &str {
        &self.original
    }

    pub fn changes(&self) -> &[Change] {
        &self.changes
    }

    pub fn focus(&self) -> usize {
        self.focus
    }

    pub fn focused(&self) -> Option<&Change> {
        self.changes.get(self.focus)
    }

    pub fn pending(&self) -> usize {
        self.changes
            .iter()
            .filter(|change| change.pending())
            .count()
    }

    pub fn notes(&self) -> usize {
        self.changes.iter().filter(|change| change.note()).count()
    }

    pub fn summary(&self) -> String {
        let applied = self
            .changes
            .iter()
            .filter(|change| change.replacement().is_some())
            .count();
        let pending = self.pending();
        if applied == 0 && pending == 0 {
            return "Nothing to change".to_string();
        }
        let changes = match applied {
            0 => String::new(),
            1 => "1 change".to_string(),
            n => format!("{n} changes"),
        };
        let choose = match pending {
            0 => "all set".to_string(),
            1 => "1 to choose".to_string(),
            n => format!("{n} to choose"),
        };
        if applied == 0 {
            return choose;
        }
        format!("{changes}, {choose}")
    }

    pub fn result_text(&self) -> String {
        let edits: Vec<(Range<usize>, &str)> = self
            .changes
            .iter()
            .filter_map(|change| {
                change
                    .replacement()
                    .map(|with| (change.range.clone(), with))
            })
            .collect();
        apply(&self.original, edits)
    }

    pub fn focus_change(&mut self, index: usize) {
        if index < self.changes.len() {
            self.focus = index;
        }
    }

    pub fn step(&mut self, forward: bool) {
        let count = self.changes.len();
        if count == 0 {
            return;
        }
        self.focus = if forward {
            (self.focus + 1) % count
        } else {
            (self.focus + count - 1) % count
        };
    }

    pub fn choose(&mut self, option: usize) -> bool {
        let Some(change) = self.changes.get_mut(self.focus) else {
            return false;
        };
        if option >= change.options.len() {
            return false;
        }
        change.choice = Choice::Option(option);
        true
    }

    pub fn keep(&mut self) -> bool {
        let Some(change) = self.changes.get_mut(self.focus) else {
            return false;
        };
        change.choice = Choice::Keep;
        true
    }

    pub fn key(&mut self, key: Key) -> Outcome {
        match key {
            Key::Enter => Outcome::Apply(self.result_text()),
            Key::Escape => Outcome::Cancel,
            Key::Tab => {
                self.step(true);
                Outcome::Continue
            }
            Key::BackTab => {
                self.step(false);
                Outcome::Continue
            }
            Key::Digit(0) | Key::Backspace => {
                self.keep();
                Outcome::Continue
            }
            Key::Digit(digit) => {
                self.choose(digit as usize - 1);
                Outcome::Continue
            }
            Key::AddWord => self.add_word(),
            Key::Other => Outcome::Continue,
        }
    }

    fn add_word(&mut self) -> Outcome {
        let Some(change) = self.focused() else {
            return Outcome::Continue;
        };
        if !change.spelling {
            return Outcome::Continue;
        }
        let word = change.original.trim().to_string();
        self.keep();
        Outcome::AddWord(word)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Checking,
    Review(Review),
    NoIssues,
    Error(String),
}

impl State {
    pub fn checked(original: &str, issues: Vec<Issue>) -> State {
        if issues.is_empty() {
            State::NoIssues
        } else {
            State::Review(Review::new(original, issues))
        }
    }

    pub fn review(&self) -> Option<&Review> {
        match self {
            State::Review(review) => Some(review),
            _ => None,
        }
    }

    pub fn review_mut(&mut self) -> Option<&mut Review> {
        match self {
            State::Review(review) => Some(review),
            _ => None,
        }
    }
}

pub trait Host {
    fn popup_state(&mut self) -> &mut State;

    fn outcome(&mut self, _outcome: Outcome) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use mend_core::{Checker, Format};

    const SAMPLE: &str = "I have 25 years and I work with software since 2019. The people is very excited about the new release. Can I make a question? I have a doubt about the API. Yesterday I go to the meetup and I talk with alot of devs.";

    const SPELLING: &str = "I apreciate your patience with me. The sentense is not correct but I try to improve every week.";

    fn review(text: &str) -> Review {
        Review::new(text, Checker::new().check(text, Format::Plain))
    }

    fn a_choice(review: &Review) -> Option<usize> {
        review
            .changes()
            .iter()
            .position(|change| !change.spelling && change.options.len() > 1)
    }

    fn spelling(review: &Review) -> Option<usize> {
        review.changes().iter().position(|change| change.spelling)
    }

    fn change_named<'a>(review: &'a Review, original: &str) -> &'a Change {
        review
            .changes()
            .iter()
            .find(|change| change.original == original)
            .expect("the word is flagged")
    }

    #[test]
    fn a_single_safe_suggestion_starts_applied() {
        let review = review("This is an test.");
        assert_eq!(review.changes().len(), 1, "{:#?}", review.changes());
        let change = &review.changes()[0];
        assert!(change.safe);
        assert_eq!(change.choice, Choice::Option(0));
        assert_eq!(review.result_text(), "This is a test.");
    }

    #[test]
    fn several_options_wait_for_the_user() {
        let review = review(SAMPLE);
        let index = a_choice(&review).expect("the sample offers a choice");
        let change = &review.changes()[index];
        assert_eq!(change.choice, Choice::Keep);
        assert!(change.pending());
        assert!(
            review.changes()[review.focus()].pending(),
            "focus starts on a change to choose"
        );
    }

    #[test]
    fn a_spelling_change_starts_applied_with_its_first_option() {
        let mut review = review("The sentense is wrong.");
        let index = spelling(&review).expect("sentense is a spelling change");
        let change = &review.changes()[index];
        assert!(change.options.len() > 1, "{:#?}", change.options);
        assert_eq!(change.choice, Choice::Option(0));
        assert!(!change.pending());
        assert_eq!(review.pending(), 0);
        assert_eq!(review.summary(), "1 change, all set");
        assert_eq!(review.result_text(), "The sentence is wrong.");
        review.focus_change(index);
        assert_eq!(review.key(Key::Digit(2)), Outcome::Continue);
        assert_eq!(review.changes()[index].choice, Choice::Option(1));
        review.key(Key::Digit(0));
        assert_eq!(review.changes()[index].choice, Choice::Keep);
        assert_eq!(review.result_text(), "The sentense is wrong.");
    }

    #[test]
    fn every_spelling_change_starts_applied() {
        let review = review(SPELLING);
        for change in review.changes().iter().filter(|change| change.spelling) {
            assert_eq!(change.choice, Choice::Option(0), "{change:#?}");
        }
        assert_eq!(review.pending(), 0);
        assert_eq!(review.summary(), "2 changes, all set");
        assert_eq!(
            review.result_text(),
            "I appreciate your patience with me. The sentence is not correct but I try to improve every week."
        );
    }

    #[test]
    fn typos_start_applied_and_names_wait_for_the_user() {
        let review = review("i love radiohead and brazillian funk");
        let name = change_named(&review, "radiohead");
        assert_eq!(name.choice, Choice::Keep, "{name:#?}");
        assert!(name.pending());
        assert!(
            name.options.iter().any(|option| option == "radioed"),
            "{name:#?}"
        );
        let typo = change_named(&review, "brazillian");
        assert_eq!(typo.choice, Choice::Option(0), "{typo:#?}");
        assert_eq!(typo.replacement(), Some("Brazilian"));
        assert_eq!(review.result_text(), "i love radiohead and Brazilian funk");
    }

    #[test]
    fn its_starts_applied_as_the_contraction() {
        let review = review("its working very well here");
        let change = change_named(&review, "its");
        assert_eq!(change.choice, Choice::Option(0), "{change:#?}");
        assert_eq!(change.replacement(), Some("it's"));
        assert_eq!(review.result_text(), "it's working very well here");
    }

    #[test]
    fn a_note_is_kept_and_never_pending() {
        let review = review(SAMPLE);
        for change in review.changes().iter().filter(|change| change.note()) {
            assert_eq!(change.choice, Choice::Keep);
            assert!(!change.pending());
        }
    }

    #[test]
    fn tab_and_backtab_move_the_focus_around_the_ends() {
        let mut review = review(SAMPLE);
        let count = review.changes().len();
        assert!(count > 2, "{count} changes");
        review.focus_change(0);
        review.key(Key::BackTab);
        assert_eq!(review.focus(), count - 1);
        review.key(Key::Tab);
        assert_eq!(review.focus(), 0);
        review.key(Key::Tab);
        assert_eq!(review.focus(), 1);
    }

    #[test]
    fn a_digit_chooses_that_option() {
        let mut review = review(SAMPLE);
        let index = a_choice(&review).expect("the sample offers a choice");
        review.focus_change(index);
        let second = review.changes()[index].options[1].clone();
        assert_eq!(review.key(Key::Digit(2)), Outcome::Continue);
        assert_eq!(review.changes()[index].choice, Choice::Option(1));
        assert!(review.result_text().contains(&second));
    }

    #[test]
    fn a_digit_past_the_last_option_changes_nothing() {
        let mut review = review(SAMPLE);
        let index = a_choice(&review).expect("the sample offers a choice");
        review.focus_change(index);
        review.key(Key::Digit(9));
        assert_eq!(review.changes()[index].choice, Choice::Keep);
    }

    #[test]
    fn zero_and_backspace_keep_the_original() {
        for key in [Key::Digit(0), Key::Backspace] {
            let mut review = review(SAMPLE);
            let index = a_choice(&review).expect("the sample offers a choice");
            review.focus_change(index);
            review.key(Key::Digit(1));
            assert!(review.changes()[index].choice != Choice::Keep);
            review.key(key);
            assert_eq!(review.changes()[index].choice, Choice::Keep);
            assert!(review.changes()[index].pending());
        }
    }

    #[test]
    fn enter_returns_the_text_with_the_chosen_options() {
        let mut review = review(SAMPLE);
        let index = a_choice(&review).expect("the sample offers a choice");
        review.focus_change(index);
        review.key(Key::Digit(1));
        let Outcome::Apply(text) = review.key(Key::Enter) else {
            panic!("enter applies")
        };
        assert_eq!(text, review.result_text());
        assert!(text.contains(&review.changes()[index].options[0]));
    }

    #[test]
    fn escape_cancels() {
        let mut review = review(SAMPLE);
        assert_eq!(review.key(Key::Escape), Outcome::Cancel);
    }

    #[test]
    fn add_word_offers_the_focused_spelling_and_keeps_it() {
        let mut review = review("The sentense is wrong.");
        let index = spelling(&review).expect("sentense is a spelling change");
        review.focus_change(index);
        let word = review.changes()[index].original.clone();
        assert_eq!(review.key(Key::AddWord), Outcome::AddWord(word));
        assert_eq!(review.changes()[index].choice, Choice::Keep);
        assert_eq!(review.result_text(), "The sentense is wrong.");
    }

    #[test]
    fn add_word_ignores_a_grammar_change() {
        let mut review = review("This is an test.");
        let before = review.changes()[0].clone();
        assert_eq!(review.key(Key::AddWord), Outcome::Continue);
        assert_eq!(review.changes()[0], before);
    }

    #[test]
    fn no_issues_leave_the_text_alone() {
        let mut review = Review::new("All good here.", Vec::new());
        assert_eq!(review.changes().len(), 0);
        assert_eq!(review.focused(), None);
        assert_eq!(review.result_text(), "All good here.");
        assert_eq!(review.summary(), "Nothing to change");
        assert_eq!(
            review.key(Key::Enter),
            Outcome::Apply("All good here.".to_string())
        );
        assert_eq!(
            State::checked("All good here.", Vec::new()),
            State::NoIssues
        );
    }

    fn change_with(original: &str, choice: Choice, options: usize) -> Change {
        Change {
            range: 0..0,
            original: original.to_string(),
            options: (0..options).map(|n| format!("option {n}")).collect(),
            message: String::new(),
            kind: "Grammar".to_string(),
            spelling: false,
            safe: choice != Choice::Keep,
            choice,
        }
    }

    #[test]
    fn the_summary_only_counts_the_changes_that_apply_a_replacement() {
        let keep = |original: &str| change_with(original, Choice::Keep, 2);
        let take = |original: &str| change_with(original, Choice::Option(0), 2);
        let summary = |changes: Vec<Change>| {
            Review {
                original: String::new(),
                changes,
                focus: 0,
            }
            .summary()
        };
        assert_eq!(summary(Vec::new()), "Nothing to change");
        assert_eq!(
            summary(vec![keep("a"), keep("b"), keep("c"), keep("d"), keep("e")]),
            "5 to choose"
        );
        assert_eq!(
            summary(vec![take("a"), take("b"), keep("c"), keep("d"), keep("e")]),
            "2 changes, 3 to choose"
        );
        assert_eq!(summary(vec![keep("a")]), "1 to choose");
        assert_eq!(summary(vec![take("a")]), "1 change, all set");
        assert_eq!(summary(vec![take("a"), take("b")]), "2 changes, all set");
    }

    #[test]
    fn a_review_of_open_choices_says_how_many_are_to_choose() {
        let open = review("i love radiohead and blackpink, hypeboy is my favorite");
        assert!(
            open.changes().iter().all(|change| change.pending()),
            "{:#?}",
            open.changes()
        );
        assert_eq!(open.summary(), "3 to choose");
        assert_eq!(
            review("The sentense is wrong.").summary(),
            "1 change, all set"
        );
    }

    fn pieces(diff: Vec<Fragment>) -> Vec<(Piece, String)> {
        diff.into_iter()
            .map(|fragment| (fragment.piece, fragment.text))
            .collect()
    }

    fn at(piece: Piece, text: &str) -> (Piece, String) {
        (piece, text.to_string())
    }

    #[test]
    fn a_rebuilt_sentence_strikes_the_old_words_and_highlights_the_new_ones() {
        let diff = word_diff("I have 25 years", "I am 25 years old");
        assert_eq!(
            pieces(diff),
            vec![
                at(Piece::Kept, "I"),
                at(Piece::Removed, "have"),
                at(Piece::Inserted, "am"),
                at(Piece::Kept, "25 years"),
                at(Piece::Inserted, "old"),
            ]
        );
    }

    #[test]
    fn a_removal_after_a_kept_word_only_strikes_the_tail() {
        let diff = word_diff("discuss about", "discuss");
        assert_eq!(
            pieces(diff),
            vec![at(Piece::Kept, "discuss"), at(Piece::Removed, "about")]
        );
    }

    #[test]
    fn one_word_swapped_for_another_reads_removed_then_inserted() {
        let diff = word_diff("make", "ask");
        assert_eq!(
            pieces(diff),
            vec![at(Piece::Removed, "make"), at(Piece::Inserted, "ask")]
        );
    }

    #[test]
    fn an_insertion_only_change_highlights_the_whole_insertion() {
        let diff = word_diff(" ", " for ");
        assert_eq!(pieces(diff), vec![at(Piece::Inserted, "for")]);
        let diff = word_diff("alot", "a lot");
        assert_eq!(
            pieces(diff),
            vec![at(Piece::Removed, "alot"), at(Piece::Inserted, "a lot")]
        );
    }

    #[test]
    fn the_change_diff_uses_the_chosen_option() {
        let mut review = review(SAMPLE);
        let index = a_choice(&review).expect("the sample offers a choice");
        review.focus_change(index);
        assert_eq!(
            pieces(review.changes()[index].diff()),
            vec![at(Piece::Removed, "a doubt")]
        );
        review.key(Key::Digit(1));
        assert_eq!(
            pieces(review.changes()[index].diff()),
            vec![
                at(Piece::Kept, "a"),
                at(Piece::Removed, "doubt"),
                at(Piece::Inserted, "question")
            ]
        );
        review.key(Key::Digit(2));
        assert_eq!(
            pieces(review.changes()[index].diff()),
            vec![
                at(Piece::Kept, "a"),
                at(Piece::Removed, "doubt"),
                at(Piece::Inserted, "quick question")
            ]
        );
    }

    fn change(kind: &str) -> Change {
        Change {
            range: 0..4,
            original: "word".to_string(),
            options: vec!["world".to_string()],
            message: String::new(),
            kind: kind.to_string(),
            spelling: false,
            safe: true,
            choice: Choice::Option(0),
        }
    }

    #[test]
    fn the_kind_names_become_friendly_labels() {
        let labels = [
            ("Spelling", "Spelling"),
            ("Typo", "Spelling"),
            ("Grammar", "Grammar"),
            ("Agreement", "Grammar"),
            ("Miscellaneous", "Grammar"),
            ("WordOrder", "Grammar"),
            ("WordChoice", "Word choice"),
            ("Usage", "Word choice"),
            ("Eggcorn", "Word choice"),
            ("Malapropism", "Word choice"),
            ("Punctuation", "Punctuation"),
            ("BoundaryError", "Spacing"),
            ("Capitalization", "Capitalization"),
            ("Enhancement", "Suggestion"),
            ("Repetition", "Suggestion"),
        ];
        for (kind, label) in labels {
            assert_eq!(change(kind).label(), label, "{kind}");
        }
        for change in review(SAMPLE).changes() {
            assert!(
                [
                    "Spelling",
                    "Grammar",
                    "Word choice",
                    "Punctuation",
                    "Spacing",
                    "Capitalization",
                    "Suggestion"
                ]
                .contains(&change.label()),
                "{} is not a friendly label",
                change.label()
            );
        }
    }
}
