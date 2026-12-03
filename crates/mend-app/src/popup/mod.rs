pub mod view;

use std::ops::Range;

use mend_core::history;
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
    let before = tokens(original);
    let after = tokens(replacement);
    if before.len() > DIFF_WORDS || after.len() > DIFF_WORDS {
        return joined(vec![
            (Piece::Removed, original),
            (Piece::Inserted, replacement),
        ]);
    }
    let same = |row: usize, column: usize| {
        let word = before[row].trim();
        !word.is_empty() && word == after[column].trim()
    };
    let mut common = vec![vec![0u16; after.len() + 1]; before.len() + 1];
    for row in (0..before.len()).rev() {
        for column in (0..after.len()).rev() {
            common[row][column] = if same(row, column) {
                common[row + 1][column + 1] + 1
            } else {
                common[row + 1][column].max(common[row][column + 1])
            };
        }
    }
    let mut pieces: Vec<(Piece, &str)> = Vec::with_capacity(before.len() + after.len());
    let (mut row, mut column) = (0, 0);
    while row < before.len() && column < after.len() {
        if same(row, column) {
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
    pieces.extend(before[row..].iter().map(|token| (Piece::Removed, *token)));
    pieces.extend(
        after[column..]
            .iter()
            .map(|token| (Piece::Inserted, *token)),
    );
    joined(pieces)
}

fn tokens(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut word = false;
    for (at, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if word {
                word = false;
                out.push(&text[start..at]);
                start = at;
            }
        } else {
            word = true;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

fn joined(pieces: Vec<(Piece, &str)>) -> Vec<Fragment> {
    let mut out: Vec<Fragment> = Vec::with_capacity(pieces.len());
    for (piece, text) in pieces {
        if text.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.piece == piece => last.text.push_str(text),
            _ => out.push(Fragment {
                piece,
                text: text.to_string(),
            }),
        }
    }
    out
}

pub fn recorded(input: &str, output: &str, issues: &[Issue]) -> Vec<history::Issue> {
    walk(input, output, issues).unwrap_or_else(|| {
        issues
            .iter()
            .map(|issue| history::Issue::of(issue, history::PENDING))
            .collect()
    })
}

fn walk(input: &str, output: &str, issues: &[Issue]) -> Option<Vec<history::Issue>> {
    let mut recorded = Vec::with_capacity(issues.len());
    let mut from = 0;
    let mut at = 0;
    for issue in issues {
        let start = issue.range.start.min(input.len());
        let end = issue.range.end.min(input.len());
        if start < from || end < start {
            return None;
        }
        let between = input.get(from..start)?;
        let rest = output.get(at..)?;
        if !rest.starts_with(between) {
            return None;
        }
        at += between.len();
        let (choice, len) = chosen(output.get(at..)?, issue)?;
        recorded.push(history::Issue::of(issue, choice));
        at += len;
        from = end;
    }
    (output.get(at..)? == input.get(from..)?).then_some(recorded)
}

fn chosen(rest: &str, issue: &Issue) -> Option<(String, usize)> {
    let applied = issue
        .replacements
        .iter()
        .filter(|replacement| rest.starts_with(replacement.as_str()))
        .max_by_key(|replacement| replacement.len());
    let original = issue.original.as_str();
    let kept = !original.is_empty() && rest.starts_with(original);
    match applied {
        Some(replacement) if !kept || replacement.len() > original.len() => Some((
            format!("{}:{replacement}", history::APPLIED),
            replacement.len(),
        )),
        _ if kept => Some((history::KEPT.to_string(), original.len())),
        None if original.is_empty() => Some((history::KEPT.to_string(), 0)),
        Some(replacement) => Some((
            format!("{}:{replacement}", history::APPLIED),
            replacement.len(),
        )),
        None => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub range: Range<usize>,
    pub original: String,
    pub options: Vec<String>,
    pub message: String,
    pub kind: String,
    pub rule: String,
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
        let kind = issue.kind.name();
        Change {
            range: issue.range.clone(),
            original: issue.original.clone(),
            options,
            message: issue.message.clone(),
            spelling: kind == "Spelling",
            kind,
            rule: issue.rule.clone(),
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
        let with = self.replacement().unwrap_or("");
        word_diff(&self.original, with)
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
    touched: bool,
    notice: Option<String>,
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
            touched: false,
            notice: None,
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
        if let Some(notice) = &self.notice {
            return notice.clone();
        }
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
        self.touched = true;
        self.notice = None;
        true
    }

    pub fn keep(&mut self) -> bool {
        let Some(change) = self.changes.get_mut(self.focus) else {
            return false;
        };
        change.choice = Choice::Keep;
        self.touched = true;
        self.notice = None;
        true
    }

    pub fn key(&mut self, key: Key) -> Outcome {
        self.notice = None;
        match key {
            Key::Enter => self.enter(),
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
                if self.choose(digit as usize - 1) {
                    return Outcome::Continue;
                }
                self.notice = Some(self.instruction());
                Outcome::Continue
            }
            Key::AddWord => self.add_word(),
            Key::Other => Outcome::Continue,
        }
    }

    pub fn retain(&mut self, keep: impl Fn(&Change) -> bool) -> bool {
        let Some(focused) = self.focused() else {
            return false;
        };
        let (range, original) = (focused.range.clone(), focused.original.clone());
        let before = self.changes.len();
        self.changes.retain(keep);
        if self.changes.len() == before {
            return false;
        }
        self.focus = self
            .changes
            .iter()
            .position(|change| change.range == range && change.original == original)
            .unwrap_or_else(|| self.focus.min(self.changes.len().saturating_sub(1)));
        self.notice = None;
        true
    }

    fn enter(&mut self) -> Outcome {
        let text = self.result_text();
        if text != self.original || self.pending() == 0 || self.touched {
            return Outcome::Apply(text);
        }
        if let Some(index) = self.changes.iter().position(Change::pending) {
            self.focus = index;
        }
        self.notice = Some(self.instruction());
        Outcome::Continue
    }

    fn instruction(&self) -> String {
        match self.focused().map(|change| change.options.len()) {
            Some(1) => "Press 1 to pick, or 0 to keep".to_string(),
            Some(options) if options > 1 => format!("Press 1-{options} to pick, or 0 to keep"),
            _ => "Nothing to pick here".to_string(),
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
        self.retain(|other| !other.original.trim().eq_ignore_ascii_case(&word));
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

    fn misspelling(kind: &str) -> bool {
        matches!(kind, "Spelling" | "Typo")
    }

    fn a_choice(review: &Review) -> Option<usize> {
        review
            .changes()
            .iter()
            .position(|change| !misspelling(&change.kind) && change.options.len() > 1)
    }

    fn spelling(review: &Review) -> Option<usize> {
        review
            .changes()
            .iter()
            .position(|change| misspelling(&change.kind))
    }

    fn dictionary(review: &Review) -> Option<usize> {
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
        for change in review
            .changes()
            .iter()
            .filter(|change| misspelling(&change.kind))
        {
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
    fn a_digit_past_the_last_option_changes_nothing_and_says_what_to_press() {
        let mut review = review(SAMPLE);
        let index = a_choice(&review).expect("the sample offers a choice");
        review.focus_change(index);
        let options = review.changes()[index].options.len();
        review.key(Key::Digit(9));
        assert_eq!(review.changes()[index].choice, Choice::Keep);
        assert_eq!(
            review.summary(),
            format!("Press 1-{options} to pick, or 0 to keep")
        );
        review.key(Key::Digit(1));
        assert_eq!(review.changes()[index].choice, Choice::Option(0));
        assert_ne!(
            review.summary(),
            format!("Press 1-{options} to pick, or 0 to keep")
        );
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
    fn enter_with_nothing_picked_keeps_the_card_and_points_at_the_first_choice() {
        let mut review = review("i love radiohead and blackpink");
        assert_eq!(review.pending(), review.changes().len());
        assert_eq!(review.key(Key::Enter), Outcome::Continue);
        assert_eq!(review.focus(), 0);
        assert!(review.summary().contains("to pick"), "{}", review.summary());
        assert_eq!(review.result_text(), review.original());
    }

    #[test]
    fn enter_after_keeping_everything_still_closes_the_card() {
        let mut review = review("i love radiohead and blackpink");
        let count = review.changes().len();
        for _ in 0..count {
            review.key(Key::Backspace);
            review.key(Key::Tab);
        }
        assert_eq!(review.pending(), count);
        let expected = review.original().to_string();
        assert_eq!(review.key(Key::Enter), Outcome::Apply(expected));
    }

    #[test]
    fn a_plain_typo_is_not_offered_to_the_dictionary() {
        let mut review = review("The teh cat sat.");
        let typo = change_named(&review, "teh");
        assert!(!typo.spelling, "{typo:#?}");
        assert_eq!(
            typo.choice,
            Choice::Option(0),
            "a transposition is fixed outright"
        );
        review.focus_change(0);
        assert_eq!(review.key(Key::AddWord), Outcome::Continue);
        assert_eq!(review.changes()[0].choice, Choice::Option(0));
        assert_eq!(review.result_text(), "The the cat sat.");
    }

    #[test]
    fn every_spelling_change_is_offered_to_the_dictionary() {
        for text in [
            SPELLING,
            "i love radiohead and blackpink, michelly writes too.",
        ] {
            let review = review(text);
            let flagged: Vec<&Change> = review
                .changes()
                .iter()
                .filter(|change| misspelling(&change.kind))
                .collect();
            assert!(!flagged.is_empty(), "{text}");
            for change in flagged {
                assert_eq!(
                    change.spelling,
                    change.kind == "Spelling",
                    "{text}: {change:#?}"
                );
            }
        }
        let spelled = review(SPELLING);
        assert!(
            spelled.changes().iter().any(|change| change.spelling),
            "{:#?}",
            spelled.changes()
        );
    }

    #[test]
    fn names_terms_and_far_misses_are_offered_to_the_dictionary() {
        for text in [
            "I use Korgl daily.",
            "We deploy with v2x now.",
            "I like the APIz design.",
        ] {
            let review = review(text);
            assert_eq!(review.changes().len(), 1, "{text}: {:#?}", review.changes());
            assert!(
                review.changes()[0].spelling,
                "{text}: {:#?}",
                review.changes()
            );
        }
    }

    #[test]
    fn add_word_takes_the_focused_spelling_out_of_the_review() {
        let mut review = review("the qwrtplk here.");
        let index = dictionary(&review).expect("qwrtplk is a word the dictionary could take");
        review.focus_change(index);
        let word = review.changes()[index].original.clone();
        assert_eq!(review.key(Key::AddWord), Outcome::AddWord(word));
        assert!(review.changes().is_empty(), "{:#?}", review.changes());
        assert_eq!(review.result_text(), "the qwrtplk here.");
    }

    #[test]
    fn add_word_drops_every_row_of_the_accepted_word_and_keeps_the_other_choices() {
        let mut review = review("i love radiohead and blackpink.");
        let kept = review
            .changes()
            .iter()
            .position(|change| change.original == "radiohead")
            .expect("radiohead");
        review.focus_change(kept);
        review.choose(0);
        let chosen = review.changes()[kept].choice;
        assert_ne!(chosen, Choice::Keep);
        let added = review
            .changes()
            .iter()
            .position(|change| change.original == "blackpink")
            .expect("blackpink");
        review.focus_change(added);
        assert_eq!(
            review.key(Key::AddWord),
            Outcome::AddWord("blackpink".to_string())
        );
        assert_eq!(review.changes().len(), 1, "{:#?}", review.changes());
        assert_eq!(review.changes()[0].original, "radiohead");
        assert_eq!(
            review.changes()[0].choice,
            chosen,
            "the earlier choice stays"
        );
        assert_eq!(review.focus(), 0, "the focus follows the row that is left");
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
            rule: String::new(),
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
                touched: false,
                notice: None,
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
                at(Piece::Removed, " have"),
                at(Piece::Inserted, " am"),
                at(Piece::Kept, " 25 years"),
                at(Piece::Inserted, " old"),
            ]
        );
    }

    fn rebuilt(fragments: &[Fragment], dropped: Piece) -> String {
        fragments
            .iter()
            .filter(|fragment| fragment.piece != dropped)
            .map(|fragment| fragment.text.as_str())
            .collect()
    }

    #[test]
    fn the_fragments_spell_the_original_and_the_replacement_exactly() {
        for (original, replacement) in [
            ("I have 25 years", "I am 25 years old"),
            ("a doubt", "a quick question"),
            ("alot", "a lot"),
            (",", ", "),
            ("Hello , world", "Hello, world"),
            ("discuss about", "discuss"),
            (" ", " for "),
        ] {
            let diff = word_diff(original, replacement);
            assert_eq!(
                rebuilt(&diff, Piece::Removed),
                replacement,
                "{original:?} to {replacement:?}"
            );
            assert_eq!(
                rebuilt(&diff, Piece::Inserted),
                original,
                "{original:?} to {replacement:?}"
            );
        }
    }

    #[test]
    fn a_removed_space_is_struck_instead_of_vanishing() {
        assert_eq!(pieces(word_diff(" ", "")), vec![at(Piece::Removed, " ")]);
    }

    #[test]
    fn an_added_space_is_marked_where_the_missing_one_was() {
        assert_eq!(
            pieces(word_diff(",", ", ")),
            vec![at(Piece::Kept, ","), at(Piece::Inserted, " ")]
        );
        assert_eq!(rebuilt(&word_diff(",", ", "), Piece::Removed), ", ");
    }

    #[test]
    fn a_removal_after_a_kept_word_only_strikes_the_tail() {
        let diff = word_diff("discuss about", "discuss");
        assert_eq!(
            pieces(diff),
            vec![at(Piece::Kept, "discuss"), at(Piece::Removed, " about")]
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
        assert_eq!(
            pieces(diff),
            vec![at(Piece::Removed, " "), at(Piece::Inserted, " for ")]
        );
        let diff = word_diff("alot", "a lot");
        assert_eq!(
            pieces(diff),
            vec![at(Piece::Removed, "alot"), at(Piece::Inserted, "a lot")]
        );
    }

    #[test]
    fn a_spelling_fix_strikes_the_old_word_and_highlights_the_new_one() {
        let spelled = review(SPELLING);
        let index = spelling(&spelled).expect("the sample has a misspelling");
        let change = &spelled.changes()[index];
        assert_eq!(change.original, "apreciate");
        assert_eq!(
            pieces(change.diff()),
            vec![
                at(Piece::Removed, "apreciate"),
                at(Piece::Inserted, "appreciate")
            ]
        );
        let typo = review("The brazillian funk is good.");
        assert_eq!(
            pieces(change_named(&typo, "brazillian").diff()),
            vec![
                at(Piece::Removed, "brazillian"),
                at(Piece::Inserted, "Brazilian")
            ]
        );
    }

    #[test]
    fn a_word_choice_keeps_the_old_word_struck() {
        let mut review = review(SAMPLE);
        let index = a_choice(&review).expect("the sample offers a choice");
        review.focus_change(index);
        assert_eq!(
            pieces(review.changes()[index].diff()),
            vec![at(Piece::Removed, "a doubt")]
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
                at(Piece::Removed, " doubt"),
                at(Piece::Inserted, " question")
            ]
        );
        review.key(Key::Digit(2));
        assert_eq!(
            pieces(review.changes()[index].diff()),
            vec![
                at(Piece::Kept, "a"),
                at(Piece::Removed, " doubt"),
                at(Piece::Inserted, " quick question")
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
            rule: String::new(),
            spelling: false,
            safe: true,
            choice: Choice::Option(0),
        }
    }

    #[test]
    fn the_recorded_choices_are_the_ones_the_final_text_shows() {
        for text in [
            SAMPLE,
            SPELLING,
            "Hello,world and welcome.",
            "Hello , world and welcome.",
            "its working very well here",
            "I have 25 years and I work here.",
        ] {
            let issues = Checker::new().check(text, Format::Plain);
            let review = Review::new(text, issues.clone());
            let result = review.result_text();
            let choices = recorded(text, &result, &issues);
            assert_eq!(choices.len(), review.changes().len(), "{text}");
            for (change, issue) in review.changes().iter().zip(&choices) {
                let wanted = match change.replacement() {
                    Some(with) => format!("applied:{with}"),
                    None => "kept".to_string(),
                };
                assert_eq!(issue.choice, wanted, "{text}: {change:#?}");
                assert_eq!(issue.original, change.original, "{text}");
                assert_eq!(issue.start..issue.end, change.range, "{text}");
                assert_eq!(issue.suggestions, change.options, "{text}");
            }
        }
    }

    #[test]
    fn a_chosen_option_is_recorded_as_the_text_it_wrote() {
        let text = "I have a doubt about the API.";
        let issues = Checker::new().check(text, Format::Plain);
        let mut review = Review::new(text, issues.clone());
        let index = a_choice(&review).expect("the sample offers a choice");
        review.focus_change(index);
        assert!(review.choose(1));
        let choices = recorded(text, &review.result_text(), &issues);
        assert_eq!(
            choices[index].choice,
            format!("applied:{}", review.changes()[index].options[1])
        );
    }

    #[test]
    fn a_selection_left_as_it_was_records_every_issue_as_kept() {
        for text in [
            SAMPLE,
            SPELLING,
            "Hello,world and welcome.",
            "Hello , world and welcome.",
            "Yesterday I go to the meetup and I talk with alot of devs.",
        ] {
            let issues = Checker::new().check(text, Format::Plain);
            assert!(!issues.is_empty(), "{text}");
            let choices = recorded(text, text, &issues);
            assert_eq!(choices.len(), issues.len(), "{text}");
            for (record, issue) in choices.iter().zip(&issues) {
                assert_eq!(
                    record.choice,
                    "kept",
                    "{text}: {:?} at {:?} could take {:?}",
                    issue.original,
                    issue.range,
                    issue.replacements
                );
            }
        }
    }

    fn an_inserted_change() -> Issue {
        let kind = Checker::new().check("This is an test.", Format::Plain)[0].kind;
        Issue {
            range: 6..6,
            original: String::new(),
            replacements: vec![" been".to_string()],
            kind,
            message: String::new(),
            rule: "Model".to_string(),
            proper: false,
            not_english: false,
            suggested_only: true,
        }
    }

    #[test]
    fn an_insertion_left_alone_is_recorded_as_kept() {
        let text = "I have worked here since 2019.";
        let choices = recorded(text, text, &[an_inserted_change()]);
        assert_eq!(choices.len(), 1, "{choices:#?}");
        assert_eq!(choices[0].choice, "kept", "{choices:#?}");
        assert_eq!(choices[0].original, "", "{choices:#?}");
    }

    #[test]
    fn an_insertion_that_was_taken_is_recorded_as_its_text() {
        let text = "I have worked here since 2019.";
        let fixed = "I have been worked here since 2019.";
        let choices = recorded(text, fixed, &[an_inserted_change()]);
        assert_eq!(choices.len(), 1, "{choices:#?}");
        assert_eq!(choices[0].choice, "applied: been", "{choices:#?}");
    }

    #[test]
    fn an_insertion_left_alone_does_not_hide_the_choices_around_it() {
        let text = "Yesterday I go to the meetup and I talk with alot of devs.";
        let mut issues = Checker::new().check(text, Format::Plain);
        assert!(issues.len() > 1, "{issues:#?}");
        let mut inserted = an_inserted_change();
        inserted.range = issues[0].range.end..issues[0].range.end;
        issues.insert(1, inserted);
        let choices = recorded(text, text, &issues);
        assert_eq!(choices.len(), issues.len(), "{choices:#?}");
        for record in &choices {
            assert_eq!(record.choice, "kept", "{choices:#?}");
        }
    }

    #[test]
    fn a_text_that_does_not_line_up_records_the_issues_as_pending() {
        let text = "This is an test.";
        let issues = Checker::new().check(text, Format::Plain);
        let choices = recorded(text, "something else entirely", &issues);
        assert_eq!(choices.len(), 1, "{choices:#?}");
        assert_eq!(choices[0].choice, "pending");
    }

    #[test]
    fn a_change_keeps_the_rule_that_produced_it() {
        let text = "This is an test.";
        let review = review(text);
        let change = review.changes().first().expect("the card has a change");
        assert_eq!(change.rule, "AnA", "{change:#?}");
        assert_eq!(change.kind, "Miscellaneous", "{change:#?}");
        assert_ne!(change.rule, change.kind, "the rule is not the kind");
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
