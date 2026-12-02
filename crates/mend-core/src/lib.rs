use std::collections::HashSet;
use std::ops::Range;
use std::sync::{Arc, LazyLock};

use harper_core::linting::{Lint, LintGroup, LintKind, Linter, Suggestion};
use harper_core::spell::{Dictionary, FstDictionary, MergedDictionary, MutableDictionary};
use harper_core::{DictWordMetadata, Document, remove_overlaps};

pub use harper_core::Dialect;
pub use model::ModelSpec;

pub mod model;
pub mod rules;
pub mod settings;
pub mod user_words;

const DEV_TOOLS: &str = include_str!("../words/dev-tools.txt");
const ABBREVIATIONS: &str = include_str!("../words/abbreviations.txt");
const CONTRACTIONS: &str = include_str!("../words/contractions.txt");

const COMMON_VARIANTS: [&str; 2] = ["cancelled", "cancelling"];

static DEV_TOOLS_SET: LazyLock<HashSet<String>> = LazyLock::new(|| word_set(DEV_TOOLS));
static ABBREVIATIONS_SET: LazyLock<HashSet<String>> = LazyLock::new(|| word_set(ABBREVIATIONS));
static CONTRACTIONS_SET: LazyLock<HashSet<String>> = LazyLock::new(|| word_set(CONTRACTIONS));

pub fn builtin_word_counts() -> (usize, usize) {
    (DEV_TOOLS_SET.len(), ABBREVIATIONS_SET.len())
}

fn word_set(raw: &str) -> HashSet<String> {
    raw.lines()
        .map(|line| line.trim().to_lowercase())
        .filter(|line| !line.is_empty())
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Casual,
    Formal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub tone: Tone,
    pub dialect: Dialect,
    pub brazilian_rules: bool,
    pub words: Vec<String>,
    pub model: Option<ModelSpec>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            tone: Tone::Casual,
            dialect: Dialect::American,
            brazilian_rules: true,
            words: Vec::new(),
            model: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Plain,
    Markdown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FixMode {
    #[default]
    Safe,
    FirstSuggestion,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub range: Range<usize>,
    pub original: String,
    pub replacements: Vec<String>,
    pub kind: Kind,
    pub message: String,
    pub proper: bool,
    pub not_english: bool,
    pub suggested_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Kind(LintKind);

impl Kind {
    pub fn name(self) -> String {
        self.0.to_string_key()
    }

    pub fn is_style(self) -> bool {
        matches!(
            self.0,
            LintKind::Enhancement
                | LintKind::Readability
                | LintKind::Redundancy
                | LintKind::Regionalism
                | LintKind::Style
                | LintKind::Formatting
        )
    }

    pub fn is_spelling(self) -> bool {
        matches!(self.0, LintKind::Spelling | LintKind::Typo)
    }

    pub fn is_capitalization(self) -> bool {
        self.0 == LintKind::Capitalization
    }

    pub fn is_repetition(self) -> bool {
        self.0 == LintKind::Repetition
    }

    pub fn is_word_choice(self) -> bool {
        self.0 == LintKind::WordChoice
    }
}

const CONTRACTION_PAIRS: [(&str, &str); 2] = [("its the", "it's the"), ("its", "it's")];

const MIN_SPELLING_LETTERS: usize = 5;
const SHORT_ACRONYM_LETTERS: usize = 5;
const FOREIGN_SPELLING_SHARE: usize = 40;

impl Issue {
    pub fn preselected(&self) -> Option<&str> {
        if self.suggested_only {
            return None;
        }
        if self.kind.is_style() {
            return None;
        }
        if self.kind.is_spelling() {
            return self.near_spelling();
        }
        if let Some(contraction) = self.contraction() {
            return Some(contraction);
        }
        (self.replacements.len() == 1).then(|| self.replacements[0].as_str())
    }

    fn near_spelling(&self) -> Option<&str> {
        if self.proper || self.not_english || self.acronym() {
            return None;
        }
        let first = self.replacements.first()?;
        if edit_distance(&self.original, first) > 1 {
            return None;
        }
        if letters(&self.original) >= MIN_SPELLING_LETTERS
            || is_adjacent_swap(&self.original, first)
        {
            return Some(first);
        }
        None
    }

    fn acronym(&self) -> bool {
        let word: Vec<char> = self
            .original
            .trim()
            .chars()
            .filter(|c| c.is_alphabetic())
            .collect();
        (2..=SHORT_ACRONYM_LETTERS).contains(&word.len()) && word.iter().all(|c| c.is_uppercase())
    }

    fn contraction(&self) -> Option<&str> {
        let original = self.original.trim();
        CONTRACTION_PAIRS.iter().find_map(|(flagged, contraction)| {
            if !original.eq_ignore_ascii_case(flagged) {
                return None;
            }
            self.replacements
                .iter()
                .find(|r| r.eq_ignore_ascii_case(contraction))
                .map(String::as_str)
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fixed {
    pub text: String,
    pub applied: Vec<Issue>,
    pub remaining: Vec<Issue>,
}

pub struct Checker {
    linter: LintGroup,
    dictionary: Arc<MergedDictionary>,
    tone: Tone,
    accepted: HashSet<String>,
    model: Option<ModelSpec>,
}

impl Checker {
    pub fn new() -> Self {
        Self::with_options(Options::default())
    }

    pub fn with_options(options: Options) -> Self {
        let mut accepted: HashSet<String> = DEV_TOOLS_SET.iter().cloned().collect();
        accepted.extend(COMMON_VARIANTS.iter().map(|word| word.to_string()));
        for word in &options.words {
            let word = word.trim().to_lowercase();
            if !word.is_empty() {
                accepted.insert(word);
            }
        }
        let mut own = MutableDictionary::new();
        for word in &accepted {
            own.append_word_str(word, DictWordMetadata::default());
        }
        if options.tone == Tone::Casual {
            for word in ABBREVIATIONS_SET.iter() {
                own.append_word_str(word, DictWordMetadata::default());
            }
        }
        let mut dictionary = MergedDictionary::new();
        dictionary.add_dictionary(FstDictionary::curated());
        dictionary.add_dictionary(Arc::new(own));
        let dictionary = Arc::new(dictionary);
        let mut linter = LintGroup::new_curated(dictionary.clone(), options.dialect);
        if options.brazilian_rules {
            linter.merge_from(rules::pack());
        }
        linter.config.set_rule_enabled("SplitWords", false);
        if options.tone == Tone::Casual {
            linter.config.set_rule_enabled("AvoidCurses", false);
            linter.config.set_rule_enabled("DiscourseMarkers", false);
        }
        Checker {
            linter,
            dictionary,
            tone: options.tone,
            accepted,
            model: options.model,
        }
    }

    pub fn check(&mut self, text: &str, format: Format) -> Vec<Issue> {
        let document = match format {
            Format::Plain => Document::new_plain_english(text, &*self.dictionary),
            Format::Markdown => Document::new_markdown_default(text, &*self.dictionary),
        };
        let source = document.get_source();
        let mut found = self.linter.lint(&document);
        found.retain(|lint| self.keeps(lint, source));
        prefer_near_spelling(&mut found, source);
        let (mut lints, mut style): (Vec<Lint>, Vec<Lint>) = found
            .into_iter()
            .partition(|l| !Kind(l.lint_kind).is_style());
        remove_overlaps(&mut lints);
        remove_overlaps(&mut style);
        style.retain(|s| {
            lints
                .iter()
                .all(|l| s.span.end <= l.span.start || l.span.end <= s.span.start)
        });
        lints.extend(style);
        let bytes = ByteOffsets::new(text);
        let mut issues: Vec<Issue> = lints
            .iter()
            .map(|lint| issue(lint, source, &bytes, self.proper_replacement(lint)))
            .collect();
        issues.sort_by_key(|i| i.range.start);
        if is_probably_not_english(text, &issues) {
            for issue in &mut issues {
                issue.not_english = true;
            }
        } else if let Some(spec) = &self.model {
            let extra: Vec<Issue> = model::check(spec, text, self.tone)
                .into_iter()
                .filter(|suggested| !issues.iter().any(|issue| touches(issue, suggested)))
                .collect();
            if !extra.is_empty() {
                issues.extend(extra);
                issues.sort_by_key(|i| i.range.start);
            }
        }
        issues
    }

    pub fn fix(&mut self, text: &str, format: Format, mode: FixMode) -> Fixed {
        let mut applied: Vec<Issue> = Vec::new();
        let mut remaining: Vec<Issue> = Vec::new();
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        for issue in self.check(text, format) {
            let with = match mode {
                FixMode::Safe => issue.preselected().map(str::to_string),
                FixMode::FirstSuggestion if !issue.kind.is_style() => {
                    issue.replacements.first().cloned()
                }
                FixMode::FirstSuggestion => None,
            };
            match with {
                Some(with) => {
                    edits.push((issue.range.clone(), with));
                    applied.push(issue);
                }
                None => remaining.push(issue),
            }
        }
        let text = apply(
            text,
            edits
                .iter()
                .map(|(range, with)| (range.clone(), with.as_str())),
        );
        Fixed {
            text,
            applied,
            remaining,
        }
    }

    fn proper_replacement(&self, lint: &Lint) -> bool {
        let Some(Suggestion::ReplaceWith(chars)) = lint.suggestions.first() else {
            return false;
        };
        let word: Vec<char> = chars
            .iter()
            .map(|c| c.to_lowercase().next().unwrap_or(*c))
            .collect();
        self.dictionary
            .get_word_metadata(&word)
            .and_then(|meta| meta.noun.as_ref().and_then(|noun| noun.is_proper))
            .unwrap_or(false)
    }

    fn keeps(&self, lint: &Lint, source: &[char]) -> bool {
        let kind = Kind(lint.lint_kind);
        let original = lint.get_str(source);
        let flagged = original.trim().to_lowercase();
        if kind.is_spelling()
            && (self.accepted.contains(&flagged) || is_handle_or_version(lint, source, &flagged))
        {
            return false;
        }
        if is_missing_to(lint, &flagged) {
            return false;
        }
        if self.tone == Tone::Formal {
            return true;
        }
        if kind.is_style() || kind.is_capitalization() {
            return false;
        }
        if CONTRACTIONS_SET.contains(&flagged) {
            return false;
        }
        if self.is_shorthand(lint, source, &flagged) {
            return false;
        }
        if kind.is_spelling() && self.is_stretched(&flagged) {
            return false;
        }
        !case_or_accent_change_only(lint, &original)
    }

    fn is_stretched(&self, flagged: &str) -> bool {
        if has_letter_run(flagged, 3) {
            return true;
        }
        let collapsed = collapse_repeats(flagged);
        collapsed != flagged
            && (STRETCHABLE.contains(&collapsed.as_str())
                || ABBREVIATIONS_SET.contains(&collapsed)
                || CONTRACTIONS_SET.contains(&collapsed))
    }

    fn is_shorthand(&self, lint: &Lint, source: &[char], flagged: &str) -> bool {
        if ABBREVIATIONS_SET.contains(flagged) {
            return true;
        }
        let mut letters = flagged.chars();
        let Some(letter) = letters.next() else {
            return false;
        };
        if letters.next().is_some() {
            return false;
        }
        if source.get(lint.span.end) == Some(&'/') {
            return ABBREVIATIONS_SET.contains(&format!("{letter}/"));
        }
        let lead = lint.span.start.checked_sub(2).and_then(|i| source.get(i));
        let slash = lint.span.start.checked_sub(1).and_then(|i| source.get(i));
        match (lead, slash) {
            (Some(lead), Some('/')) => ABBREVIATIONS_SET.contains(&format!("{lead}/{letter}")),
            _ => false,
        }
    }
}

impl Default for Checker {
    fn default() -> Self {
        Self::new()
    }
}

fn case_or_accent_change_only(lint: &Lint, original: &str) -> bool {
    let original = unaccented(original);
    lint.suggestions.iter().any(|suggestion| match suggestion {
        Suggestion::ReplaceWith(chars) => unaccented(&chars.iter().collect::<String>()) == original,
        Suggestion::InsertAfter(_) | Suggestion::Remove => false,
    })
}

fn unaccented(word: &str) -> String {
    word.trim().chars().map(lowercase_and_unaccent).collect()
}

fn lowercase_and_unaccent(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'a',
        'ç' | 'Ç' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
        'ñ' | 'Ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' => 'o',
        'ø' | 'Ø' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
        'ý' | 'ÿ' | 'Ý' | 'Ÿ' => 'y',
        other => other.to_lowercase().next().unwrap_or(other),
    }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.trim().chars().flat_map(char::to_lowercase).collect();
    let b: Vec<char> = b.trim().chars().flat_map(char::to_lowercase).collect();
    let mut grid: Vec<Vec<usize>> = Vec::with_capacity(a.len() + 1);
    grid.push((0..=b.len()).collect());
    for row in 1..=a.len() {
        let mut line = vec![0usize; b.len() + 1];
        line[0] = row;
        grid.push(line);
    }
    for row in 1..=a.len() {
        for column in 1..=b.len() {
            let cost = usize::from(a[row - 1] != b[column - 1]);
            let mut best = (grid[row - 1][column] + 1)
                .min(grid[row][column - 1] + 1)
                .min(grid[row - 1][column - 1] + cost);
            if row > 1 && column > 1 && a[row - 1] == b[column - 2] && a[row - 2] == b[column - 1] {
                best = best.min(grid[row - 2][column - 2] + 1);
            }
            grid[row][column] = best;
        }
    }
    grid[a.len()][b.len()]
}

fn letters(word: &str) -> usize {
    word.chars().filter(|c| c.is_alphabetic()).count()
}

fn is_adjacent_swap(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.trim().chars().flat_map(char::to_lowercase).collect();
    let b: Vec<char> = b.trim().chars().flat_map(char::to_lowercase).collect();
    if a.len() != b.len() || a.len() < 2 {
        return false;
    }
    let differing: Vec<usize> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
    differing.len() == 2
        && differing[1] == differing[0] + 1
        && a[differing[0]] == b[differing[1]]
        && a[differing[1]] == b[differing[0]]
}

fn word_count(text: &str) -> usize {
    text.split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}' || c == '-'))
        .filter(|token| token.chars().any(char::is_alphabetic))
        .count()
}

fn touches(issue: &Issue, suggested: &Issue) -> bool {
    if suggested.range.is_empty() {
        suggested.range.start >= issue.range.start && suggested.range.start <= issue.range.end
    } else {
        suggested.range.start < issue.range.end && issue.range.start < suggested.range.end
    }
}

fn is_probably_not_english(text: &str, issues: &[Issue]) -> bool {
    let words = word_count(text);
    if words == 0 {
        return false;
    }
    let flagged = issues
        .iter()
        .filter(|issue| issue.kind.is_spelling())
        .count();
    flagged * 100 >= words * FOREIGN_SPELLING_SHARE
}

fn prefer_near_spelling(lints: &mut Vec<Lint>, source: &[char]) {
    let near: Vec<(usize, usize, String)> = lints
        .iter()
        .filter(|lint| Kind(lint.lint_kind).is_spelling())
        .filter_map(|lint| match lint.suggestions.first() {
            Some(Suggestion::ReplaceWith(chars)) => Some((
                lint.span.start,
                lint.span.end,
                chars.iter().collect::<String>(),
            )),
            _ => None,
        })
        .collect();
    if near.is_empty() {
        return;
    }
    lints.retain(|lint| {
        let kind = Kind(lint.lint_kind);
        if !kind.is_word_choice() {
            return true;
        }
        let original = lint.get_str(source);
        let near_spelling = near.iter().any(|(start, end, with)| {
            *start == lint.span.start
                && *end == lint.span.end
                && edit_distance(&original, with) <= 1
        });
        if !near_spelling {
            return true;
        }
        let guesses: Option<Vec<String>> = lint
            .suggestions
            .iter()
            .map(|suggestion| match suggestion {
                Suggestion::ReplaceWith(chars) => Some(chars.iter().collect::<String>()),
                Suggestion::InsertAfter(_) | Suggestion::Remove => None,
            })
            .collect();
        match guesses {
            Some(guesses) => guesses
                .iter()
                .any(|guess| edit_distance(&original, guess) <= 1),
            None => true,
        }
    });
}

fn is_handle_or_version(lint: &Lint, source: &[char], flagged: &str) -> bool {
    let lead = lint.span.start.checked_sub(1).and_then(|i| source.get(i));
    matches!(lead, Some('#') | Some('@')) || is_version_token(flagged)
}

fn is_version_token(word: &str) -> bool {
    let Some(rest) = word.strip_prefix('v') else {
        return false;
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn is_missing_to(lint: &Lint, flagged: &str) -> bool {
    if !matches!(flagged, "try" | "tries" | "tried") {
        return false;
    }
    lint.suggestions.iter().any(|suggestion| {
        matches!(suggestion, Suggestion::InsertAfter(chars) if chars == &[' ', 't', 'o'])
    })
}

fn has_letter_run(word: &str, run: usize) -> bool {
    let mut chars = word.chars();
    let mut last = chars.next();
    let mut count = last.map(|_| 1).unwrap_or(0);
    for c in chars {
        count = if last.is_some_and(|last| last.eq_ignore_ascii_case(&c)) {
            count + 1
        } else {
            1
        };
        last = Some(c);
        if count >= run {
            return true;
        }
    }
    false
}

const STRETCHABLE: &[&str] = &[
    "ah", "aw", "bro", "cute", "damn", "god", "hey", "hi", "love", "nice", "no", "oh", "ok",
    "okay", "omg", "please", "so", "sorry", "wow", "yay", "yeah", "yes", "yo",
];

fn collapse_repeats(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for c in word.chars() {
        let repeated = out
            .chars()
            .next_back()
            .is_some_and(|last| last.eq_ignore_ascii_case(&c));
        if !repeated {
            out.push(c);
        }
    }
    out
}

pub fn apply<'a>(text: &str, edits: impl IntoIterator<Item = (Range<usize>, &'a str)>) -> String {
    let mut edits: Vec<_> = edits.into_iter().collect();
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (range, with) in edits {
        if range.start < at {
            continue;
        }
        out.push_str(&text[at..range.start]);
        out.push_str(with);
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
}

fn issue(lint: &Lint, source: &[char], bytes: &ByteOffsets, proper: bool) -> Issue {
    let original: String = lint.span.get_content(source).iter().collect();
    let replacements = lint
        .suggestions
        .iter()
        .map(|s| match s {
            Suggestion::ReplaceWith(chars) => chars.iter().collect(),
            Suggestion::InsertAfter(chars) => {
                original.chars().chain(chars.iter().copied()).collect()
            }
            Suggestion::Remove => String::new(),
        })
        .collect::<Vec<String>>();
    let mut deduped: Vec<String> = Vec::with_capacity(replacements.len());
    for r in replacements {
        if r != original && !deduped.contains(&r) {
            deduped.push(r);
        }
    }
    if !deduped.is_empty() && original.trim().eq_ignore_ascii_case("its the") {
        let contraction = "it's the".to_string();
        deduped.retain(|r| *r != contraction);
        deduped.insert(0, contraction);
    }
    Issue {
        range: bytes.of(lint.span.start)..bytes.of(lint.span.end),
        original,
        replacements: deduped,
        kind: Kind(lint.lint_kind),
        message: lint.message.clone(),
        proper,
        not_english: false,
        suggested_only: false,
    }
}

struct ByteOffsets(Vec<usize>);

impl ByteOffsets {
    fn new(text: &str) -> Self {
        let mut offsets: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        offsets.push(text.len());
        ByteOffsets(offsets)
    }

    fn of(&self, char_index: usize) -> usize {
        self.0
            .get(char_index)
            .copied()
            .unwrap_or(*self.0.last().unwrap_or(&0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CASUAL_LINES: [&str; 4] = [
        "btw i just shipped my first rust crate lol, tbh it was way easier than i thought",
        "imo neovim + hyprland is the best setup, idk why ppl still use vscode",
        "just pushed to github, check the readme and the kubectl config pls",
        "gonna rewrite it in typescript w/ bun and deploy on vercel tmrw",
    ];

    fn formal() -> Checker {
        Checker::with_options(Options {
            tone: Tone::Formal,
            ..Options::default()
        })
    }

    fn casual_and_formal(text: &str) -> (Vec<Issue>, Vec<Issue>) {
        (
            Checker::new().check(text, Format::Plain),
            formal().check(text, Format::Plain),
        )
    }

    #[test]
    fn no_word_is_flagged_as_two_words_in_either_tone() {
        let text = "radiohead skyrim colateral inequal lightspeed opensource";
        let (casual, strict) = casual_and_formal(text);
        for issues in [casual, strict] {
            assert!(
                issues
                    .iter()
                    .all(|i| !i.message.contains("should probably be written as")
                        && !i.message.contains("has a missing space")),
                "{issues:#?}"
            );
        }
    }

    #[test]
    fn a_misspelling_keeps_the_spell_checker_suggestion() {
        let mut checker = Checker::new();
        let issues = checker.check("colateral inequal", Format::Plain);
        let colateral = issues
            .iter()
            .find(|i| i.original == "colateral")
            .expect("flags colateral");
        assert!(
            colateral.replacements.iter().any(|r| r == "collateral"),
            "{colateral:#?}"
        );
        let inequal = issues
            .iter()
            .find(|i| i.original == "inequal")
            .expect("flags inequal");
        assert!(
            inequal.replacements.iter().any(|r| r == "unequal"),
            "{inequal:#?}"
        );
    }

    #[test]
    fn casual_tone_ignores_offensive_language() {
        let (casual, strict) = casual_and_formal("fuck this shit");
        assert!(casual.is_empty(), "{casual:#?}");
        assert_eq!(strict.len(), 2, "{strict:#?}");
        assert!(
            strict
                .iter()
                .all(|i| i.message.contains("offensive language")),
            "{strict:#?}"
        );
    }

    #[test]
    fn casual_tone_accepts_missing_apostrophes() {
        let text = "dont doesnt didnt cant wont isnt arent wasnt werent havent hasnt hadnt shouldnt \
            wouldnt couldnt thats whats im ive youre theyre theres";
        let (casual, strict) = casual_and_formal(text);
        assert!(casual.is_empty(), "{casual:#?}");
        assert!(
            strict
                .iter()
                .any(|i| i.original.eq_ignore_ascii_case("dont")),
            "{strict:#?}"
        );
    }

    #[test]
    fn casual_tone_accepts_missing_apostrophes_in_any_casing() {
        let issues = Checker::new().check("Im here, IM fine, Thats WHATS Youre", Format::Plain);
        assert!(issues.is_empty(), "{issues:#?}");
    }

    #[test]
    fn casual_tone_accepts_stretched_words() {
        let text = "yeahhh YEAHH noo stickyyyyyyyyyyyyyyyyyyyyy OHHHH dramaaaaa sooo pleaseee";
        let (casual, strict) = casual_and_formal(text);
        assert!(casual.is_empty(), "{casual:#?}");
        assert!(
            strict
                .iter()
                .any(|i| i.original.eq_ignore_ascii_case("yeahhh")),
            "{strict:#?}"
        );
    }

    #[test]
    fn doubled_letter_misspellings_still_flag_in_casual() {
        for word in ["untill", "allready", "acess", "tommorrow"] {
            let (casual, _) = casual_and_formal(&format!("see you {word} then"));
            assert!(
                casual.iter().any(|i| i.original == word),
                "{word}: {casual:#?}"
            );
        }
    }

    #[test]
    fn casual_tone_accepts_words_with_a_letter_run() {
        let (casual, strict) = casual_and_formal("UUUUuuuuu ACORDAAAAA");
        assert!(casual.is_empty(), "{casual:#?}");
        assert!(!strict.is_empty(), "{strict:#?}");
    }

    #[test]
    fn casual_tone_accepts_the_new_shorthand() {
        let text = "bday gf bf alr cus ff mf sec af smth ig yall";
        let (casual, strict) = casual_and_formal(text);
        assert!(casual.is_empty(), "{casual:#?}");
        assert!(!strict.is_empty(), "{strict:#?}");
    }

    #[test]
    fn hashtags_handles_and_versions_are_never_spelled_out() {
        let text = "check #RTXOn and #RTXPowersPlay with @zeddotdev on v4.1.83, v0 and v2";
        let (casual, strict) = casual_and_formal(text);
        for issues in [casual, strict] {
            assert!(issues.iter().all(|i| !i.kind.is_spelling()), "{issues:#?}");
        }
    }

    #[test]
    fn try_is_never_given_a_missing_to() {
        let (casual, strict) =
            casual_and_formal("everyone should try hex, she tries more, we tried it");
        for issues in [casual, strict] {
            assert!(
                issues.iter().all(|i| !matches!(
                    i.original.to_lowercase().as_str(),
                    "try" | "tries" | "tried"
                )),
                "{issues:#?}"
            );
        }
        let issues = Checker::new().check("i need talk to him", Format::Plain);
        let need = issues
            .iter()
            .find(|i| i.original == "need")
            .expect("still flags need");
        assert!(
            need.replacements.iter().any(|r| r == "need to"),
            "{need:#?}"
        );
    }

    #[test]
    fn casual_tone_ignores_changes_that_are_only_case_or_accents() {
        let text = "april is coming with pokemon";
        let (casual, strict) = casual_and_formal(text);
        assert!(casual.is_empty(), "{casual:#?}");
        assert!(strict.iter().any(|i| i.original == "april"), "{strict:#?}");
        assert!(
            strict.iter().any(|i| i.original == "pokemon"),
            "{strict:#?}"
        );
    }

    #[test]
    fn casual_tone_does_not_ask_for_a_comma_after_also() {
        let text = "also i really need help";
        let (casual, strict) = casual_and_formal(text);
        assert!(casual.iter().all(|i| i.original != "also"), "{casual:#?}");
        assert!(strict.iter().any(|i| i.original == "also"), "{strict:#?}");
    }

    #[test]
    fn cancelled_and_cancelling_are_accepted_in_both_tones() {
        let (casual, strict) = casual_and_formal("cancelled and cancelling");
        assert!(casual.is_empty(), "{casual:#?}");
        assert!(strict.is_empty(), "{strict:#?}");
    }

    #[test]
    fn casual_tone_still_flags_the_mistakes_that_matter() {
        let mut checker = Checker::new();
        for (text, flagged) in [
            ("wake up its the 1st", "its the"),
            ("its getting stickyyyyyyyyyyyyyyyyyyyyy", "its"),
            ("dance everyday with me", "everyday"),
            ("EXATCLY", "EXATCLY"),
            ("brazillian", "brazillian"),
            ("I have 25 years", "I have 25 years"),
            ("the people is happy", "is"),
        ] {
            let issues = checker.check(text, Format::Plain);
            let found = issues
                .iter()
                .any(|i| i.original.to_lowercase().contains(&flagged.to_lowercase()));
            assert!(found, "{text}\n{issues:#?}");
        }
    }

    #[test]
    fn finds_a_misspelling_with_byte_ranges() {
        let mut checker = Checker::new();
        let text = "Olá! This sentense has a typo.";
        let issues = checker.check(text, Format::Plain);
        let typo = issues
            .iter()
            .find(|i| i.original == "sentense")
            .expect("flags sentense");
        assert_eq!(&text[typo.range.clone()], "sentense");
        assert!(typo.kind.is_spelling());
        assert!(typo.replacements.iter().any(|r| r == "sentence"));
    }

    #[test]
    fn safe_fix_leaves_ambiguous_issues() {
        let mut checker = Checker::new();
        let fixed = checker.fix("This is an test.", Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "This is a test.");
        assert_eq!(fixed.applied.len(), 1);
    }

    fn preselection(checker: &mut Checker, text: &str, original: &str) -> Option<String> {
        checker
            .check(text, Format::Plain)
            .into_iter()
            .find(|issue| issue.original == original)
            .unwrap_or_else(|| panic!("{original} is flagged in {text}"))
            .preselected()
            .map(str::to_string)
    }

    #[test]
    fn near_typos_are_preselected() {
        let mut checker = Checker::new();
        for (word, with) in [
            ("EXATCLY", "Exactly"),
            ("brazillian", "Brazilian"),
            ("colateral", "collateral"),
            ("untill", "until"),
            ("recieve", "receive"),
            ("definately", "definitely"),
            ("seperate", "separate"),
            ("tommorrow", "tomorrow"),
            ("occured", "occurred"),
            ("becuase", "because"),
            ("teh", "the"),
            ("hte", "the"),
        ] {
            let text = format!("i wrote {word} in my notes");
            let found = preselection(&mut checker, &text, word);
            assert_eq!(found.as_deref(), Some(with), "{word}");
        }
    }

    #[test]
    fn short_words_wait_for_the_user() {
        let mut checker = Checker::new();
        for word in [
            "larp", "slk", "smb", "krl", "tem", "eu", "se", "nem", "ver", "o", "wich",
        ] {
            let text = format!("i wrote {word} in my notes");
            let issues = checker.check(&text, Format::Plain);
            let issue = issues
                .iter()
                .find(|i| i.original == word)
                .unwrap_or_else(|| panic!("{word} is flagged in {text}"));
            assert!(!issue.replacements.is_empty(), "{word}: {issue:#?}");
            assert_eq!(issue.preselected(), None, "{word}: {issue:#?}");
        }
    }

    #[test]
    fn short_all_caps_words_look_like_acronyms() {
        let mut checker = Checker::new();
        for word in ["ROBUX", "GRAH", "VOU", "TEM"] {
            let text = format!("i wrote {word} in my notes");
            let issues = checker.check(&text, Format::Plain);
            let issue = issues
                .iter()
                .find(|i| i.original == word)
                .unwrap_or_else(|| panic!("{word} is flagged in {text}"));
            assert_eq!(issue.preselected(), None, "{word}: {issue:#?}");
        }
        let issues = checker.check("i wrote ROBUX in my notes", Format::Plain);
        let robux = issues
            .iter()
            .find(|i| i.original == "ROBUX")
            .expect("ROBUX is flagged");
        assert!(
            edit_distance("ROBUX", &robux.replacements[0]) <= 1,
            "{robux:#?}"
        );
    }

    #[test]
    fn a_portuguese_sentence_gets_no_preselected_spelling_fix() {
        let mut checker = Checker::new();
        let text = "vai se fuder elon musk morre praga";
        let fixed = checker.fix(text, Format::Plain, FixMode::Safe);
        assert!(
            fixed.applied.iter().all(|i| !i.kind.is_spelling()),
            "{:#?}",
            fixed.applied
        );
        let issues = checker.check(text, Format::Plain);
        let spelling: Vec<&Issue> = issues.iter().filter(|i| i.kind.is_spelling()).collect();
        assert!(!spelling.is_empty(), "{issues:#?}");
        assert!(spelling.iter().all(|i| i.not_english), "{spelling:#?}");
        assert!(
            spelling.iter().all(|i| i.preselected().is_none()),
            "{spelling:#?}"
        );
    }

    #[test]
    fn a_single_foreign_word_gets_no_preselected_spelling_fix() {
        let mut checker = Checker::new();
        for word in ["onde", "impossivel"] {
            let issues = checker.check(word, Format::Plain);
            let issue = issues
                .iter()
                .find(|i| i.original == word)
                .unwrap_or_else(|| panic!("{word} is flagged"));
            assert!(issue.not_english, "{word}: {issue:#?}");
            assert_eq!(issue.preselected(), None, "{word}: {issue:#?}");
        }
    }

    #[test]
    fn an_english_sentence_with_one_typo_is_still_fixed() {
        let mut checker = Checker::new();
        let fixed = checker.fix(
            "i dropped the colateral damage report",
            Format::Plain,
            FixMode::Safe,
        );
        assert_eq!(fixed.text, "i dropped the collateral damage report");
    }

    #[test]
    fn english_text_with_a_few_names_is_not_treated_as_foreign() {
        let mut checker = Checker::new();
        let text = "i love radiohead and blackpink, hypeboy is my favorite";
        let issues = checker.check(text, Format::Plain);
        assert!(issues.iter().all(|i| !i.not_english), "{issues:#?}");
        let fixed = checker.fix(
            "i love blackpink and the colateral funk",
            Format::Plain,
            FixMode::Safe,
        );
        assert!(fixed.text.contains("collateral"), "{fixed:#?}");
    }

    #[test]
    fn unknown_names_and_slang_wait_for_the_user() {
        let mut checker = Checker::new();
        for word in [
            "radiohead",
            "blackpink",
            "hypeboy",
            "ragebait",
            "beatmaker",
            "openclaw",
            "lightspeed",
            "existindo",
            "mitando",
            "michelly",
        ] {
            let text = format!("i wrote {word} in my notes");
            let issues = checker.check(&text, Format::Plain);
            let issue = issues
                .iter()
                .find(|i| i.original == word)
                .unwrap_or_else(|| panic!("{word} is flagged in {text}"));
            assert!(!issue.not_english, "{word}: {issue:#?}");
            assert!(!issue.replacements.is_empty(), "{word}: {issue:#?}");
            assert_eq!(issue.preselected(), None, "{word}: {issue:#?}");
        }
    }

    #[test]
    fn its_takes_the_contraction_even_with_two_suggestions() {
        let mut checker = Checker::new();
        let issues = checker.check("its working very well here", Format::Plain);
        let its = issues
            .iter()
            .find(|i| i.original == "its")
            .expect("its is flagged");
        assert!(its.replacements.iter().any(|r| r == "it has"), "{its:#?}");
        assert_eq!(its.preselected(), Some("it's"));
    }

    #[test]
    fn its_the_offers_the_contraction_first() {
        let mut checker = Checker::new();
        let issues = checker.check("wake up its the 1st of the month", Format::Plain);
        let phrase = issues
            .iter()
            .find(|i| i.original == "its the")
            .expect("its the is flagged");
        assert_eq!(phrase.kind.name(), "Repetition");
        assert_eq!(phrase.replacements[0], "it's the", "{phrase:#?}");
        assert!(
            phrase.replacements.iter().any(|r| r == "its"),
            "{phrase:#?}"
        );
        assert!(
            phrase.replacements.iter().any(|r| r == "the"),
            "{phrase:#?}"
        );
        assert_eq!(phrase.preselected(), Some("it's the"));
    }

    #[test]
    fn safe_fix_applies_only_the_preselected_replacement() {
        let mut checker = Checker::new();
        for (text, fixed) in [
            (
                "HAPPENED THE EXATCLY SAME THING",
                "HAPPENED THE Exactly SAME THING",
            ),
            ("i love radiohead", "i love radiohead"),
            ("its working very well here", "it's working very well here"),
            (
                "wake up its the 1st of the month",
                "wake up it's the 1st of the month",
            ),
        ] {
            assert_eq!(
                checker.fix(text, Format::Plain, FixMode::Safe).text,
                fixed,
                "{text}"
            );
        }
    }

    #[test]
    fn a_long_sentence_warning_does_not_hide_real_errors() {
        let text = "This sentense keeps going and going because it just keeps adding more and more words \
            without ever stopping for a breath and it goes on for so long that the checker should call it \
            far too long to read comfortably in one go.";
        let issues = Checker::new().check(text, Format::Plain);
        assert!(
            issues.iter().any(|i| i.original == "sentense"),
            "{issues:#?}"
        );
    }

    #[test]
    fn casual_tone_leaves_each_sample_line_alone() {
        let mut checker = Checker::new();
        for line in CASUAL_LINES {
            let issues = checker.check(line, Format::Plain);
            assert!(issues.is_empty(), "{line}\n{issues:#?}");
        }
    }

    #[test]
    fn casual_tone_leaves_the_whole_sample_alone() {
        let text = CASUAL_LINES.join("\n");
        let issues = Checker::new().check(&text, Format::Plain);
        assert!(issues.is_empty(), "{issues:#?}");
    }

    #[test]
    fn casual_tone_accepts_slash_shorthands() {
        let text = "shipped it w/ docs and w/o tests, gonna fix that tmrw";
        let issues = Checker::new().check(text, Format::Plain);
        assert!(issues.is_empty(), "{issues:#?}");
    }

    #[test]
    fn formal_tone_still_flags_lowercase_i_and_btw() {
        let mut checker = formal();
        let issues = checker.check("i think btw it works", Format::Plain);
        assert!(issues.iter().any(|i| i.original == "i"), "{issues:#?}");
        assert!(
            issues
                .iter()
                .any(|i| i.original.eq_ignore_ascii_case("btw")),
            "{issues:#?}"
        );
    }

    #[test]
    fn real_errors_survive_casual_tone() {
        let mut checker = Checker::new();
        let article = checker.check("This is an test.", Format::Plain);
        assert!(article.iter().any(|i| i.original == "an"), "{article:#?}");
        let agreement = checker.check("He don't know.", Format::Plain);
        assert!(!agreement.is_empty(), "{agreement:#?}");
    }

    #[test]
    fn dev_tool_names_are_accepted_in_any_casing() {
        let text = "Kubectl, KUBECTL and Neovim.";
        let mut casual = Checker::new();
        let issues = casual.check(text, Format::Plain);
        assert!(
            issues
                .iter()
                .all(|i| !i.original.eq_ignore_ascii_case("kubectl")),
            "{issues:#?}"
        );
        assert!(
            issues
                .iter()
                .all(|i| !i.original.eq_ignore_ascii_case("neovim")),
            "{issues:#?}"
        );
        let mut strict = formal();
        let issues = strict.check(text, Format::Plain);
        assert!(
            issues
                .iter()
                .all(|i| !i.original.eq_ignore_ascii_case("kubectl")),
            "{issues:#?}"
        );
        assert!(
            issues
                .iter()
                .all(|i| !i.original.eq_ignore_ascii_case("neovim")),
            "{issues:#?}"
        );
    }

    #[test]
    fn user_words_are_accepted_in_both_tones() {
        let text = "Ask Pedrinho about it.";
        let flagged = |checker: &mut Checker| {
            checker
                .check(text, Format::Plain)
                .iter()
                .any(|i| i.original == "Pedrinho")
        };
        assert!(flagged(&mut Checker::new()));
        assert!(flagged(&mut formal()));
        let words = vec!["Pedrinho".to_string()];
        assert!(!flagged(&mut Checker::with_options(Options {
            words: words.clone(),
            ..Options::default()
        })));
        assert!(!flagged(&mut Checker::with_options(Options {
            words,
            tone: Tone::Formal,
            ..Options::default()
        })));
    }

    #[test]
    fn user_words_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "mend-user-words-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let path = dir.join("words.txt");
        assert_eq!(user_words::load(&path).unwrap(), Vec::<String>::new());
        assert!(user_words::add(&path, "Pedrinho").unwrap());
        assert!(!user_words::add(&path, "pedrinho").unwrap());
        assert!(user_words::add(&path, "Ana").unwrap());
        assert_eq!(
            user_words::load(&path).unwrap(),
            vec!["Ana".to_string(), "Pedrinho".to_string()]
        );
        assert!(user_words::remove(&path, "PEDRINHO").unwrap());
        assert!(!user_words::remove(&path, "Pedrinho").unwrap());
        assert_eq!(user_words::load(&path).unwrap(), vec!["Ana".to_string()]);
        std::fs::remove_dir_all(&dir).expect("cleans up the temp word file");
    }

    #[test]
    fn apply_splices_in_order_and_skips_overlaps() {
        assert_eq!(
            apply("abcdef", [(4..5, "E"), (0..1, "A"), (0..2, "x")]),
            "AbcdEf"
        );
    }

    fn with_model() -> Option<Checker> {
        let id = model::ModelId::GecT5Small;
        if !id.is_installed() {
            return None;
        }
        let options = Options {
            model: id.spec(),
            brazilian_rules: false,
            ..Options::default()
        };
        Some(Checker::with_options(options))
    }

    fn sample(range: Range<usize>) -> Issue {
        Issue {
            range,
            original: String::new(),
            replacements: Vec::new(),
            kind: Kind(LintKind::Grammar),
            message: String::new(),
            proper: false,
            not_english: false,
            suggested_only: true,
        }
    }

    #[test]
    fn overlap_detection_covers_spans_and_insertions() {
        let rule = sample(3..7);
        assert!(touches(&rule, &sample(3..7)));
        assert!(touches(&rule, &sample(5..9)));
        assert!(touches(&rule, &sample(0..4)));
        assert!(!touches(&rule, &sample(7..9)));
        assert!(!touches(&rule, &sample(0..3)));
        assert!(touches(&rule, &sample(3..3)));
        assert!(touches(&rule, &sample(7..7)));
        assert!(!touches(&rule, &sample(8..8)));
    }

    #[test]
    fn model_suggestions_are_never_preselected() {
        let Some(mut checker) = with_model() else {
            return;
        };
        let text = "he dont like it";
        let issues = checker.check(text, Format::Plain);
        let suggested: Vec<&Issue> = issues.iter().filter(|issue| issue.suggested_only).collect();
        assert!(!suggested.is_empty(), "{issues:#?}");
        assert!(
            suggested.iter().all(|issue| issue.preselected().is_none()),
            "{issues:#?}"
        );
    }

    #[test]
    fn model_suggestions_are_never_applied_in_safe_mode() {
        let Some(mut checker) = with_model() else {
            return;
        };
        let fixed = checker.fix("he dont like it", Format::Plain, FixMode::Safe);
        assert!(
            fixed.applied.iter().all(|issue| !issue.suggested_only),
            "{:#?}",
            fixed.applied
        );
        assert!(
            fixed.remaining.iter().any(|issue| issue.suggested_only),
            "{:#?}",
            fixed.remaining
        );
    }

    #[test]
    fn model_suggestions_never_touch_a_rule_issue() {
        let Some(mut checker) = with_model() else {
            return;
        };
        for text in ["this is an test", "he dont like it", "i was waiting you"] {
            let issues = checker.check(text, Format::Plain);
            for suggested in issues.iter().filter(|issue| issue.suggested_only) {
                let touches_rule = issues
                    .iter()
                    .filter(|issue| !issue.suggested_only)
                    .any(|rule| touches(rule, suggested));
                assert!(!touches_rule, "{text}: {issues:#?}");
            }
        }
    }

    #[test]
    fn the_model_stays_off_without_a_directory() {
        let mut checker = Checker::new();
        let issues = checker.check("he dont like it", Format::Plain);
        assert!(
            issues.iter().all(|issue| !issue.suggested_only),
            "{issues:#?}"
        );
    }
}
