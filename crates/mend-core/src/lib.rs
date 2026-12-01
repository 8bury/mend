use std::collections::HashSet;
use std::ops::Range;
use std::sync::{Arc, LazyLock};

use harper_core::linting::{Lint, LintGroup, LintKind, Linter, Suggestion};
use harper_core::spell::{FstDictionary, MergedDictionary, MutableDictionary};
use harper_core::{DictWordMetadata, Document, remove_overlaps};

pub use harper_core::Dialect;

pub mod rules;
pub mod user_words;

const DEV_TOOLS: &str = include_str!("../words/dev-tools.txt");
const ABBREVIATIONS: &str = include_str!("../words/abbreviations.txt");

static DEV_TOOLS_SET: LazyLock<HashSet<String>> = LazyLock::new(|| word_set(DEV_TOOLS));
static ABBREVIATIONS_SET: LazyLock<HashSet<String>> = LazyLock::new(|| word_set(ABBREVIATIONS));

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
}

impl Default for Options {
    fn default() -> Self {
        Options {
            tone: Tone::Casual,
            dialect: Dialect::American,
            brazilian_rules: true,
            words: Vec::new(),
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
}

impl Issue {
    pub fn is_safe(&self) -> bool {
        self.replacements.len() == 1 && !self.kind.is_style()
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
}

impl Checker {
    pub fn new() -> Self {
        Self::with_options(Options::default())
    }

    pub fn with_options(options: Options) -> Self {
        let mut accepted: HashSet<String> = DEV_TOOLS_SET.iter().cloned().collect();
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
        Checker { linter, dictionary, tone: options.tone, accepted }
    }

    pub fn check(&mut self, text: &str, format: Format) -> Vec<Issue> {
        let document = match format {
            Format::Plain => Document::new_plain_english(text, &*self.dictionary),
            Format::Markdown => Document::new_markdown_default(text, &*self.dictionary),
        };
        let source = document.get_source();
        let mut found = self.linter.lint(&document);
        found.retain(|lint| self.keeps(lint, source));
        let (mut lints, mut style): (Vec<Lint>, Vec<Lint>) =
            found.into_iter().partition(|l| !Kind(l.lint_kind).is_style());
        remove_overlaps(&mut lints);
        remove_overlaps(&mut style);
        style.retain(|s| lints.iter().all(|l| s.span.end <= l.span.start || l.span.end <= s.span.start));
        lints.extend(style);
        let bytes = ByteOffsets::new(text);
        let mut issues: Vec<Issue> = lints.iter().map(|lint| issue(lint, source, &bytes)).collect();
        issues.sort_by_key(|i| i.range.start);
        issues
    }

    pub fn fix(&mut self, text: &str, format: Format, mode: FixMode) -> Fixed {
        let (applied, remaining): (Vec<Issue>, Vec<Issue>) =
            self.check(text, format).into_iter().partition(|issue| match mode {
                FixMode::Safe => issue.is_safe(),
                FixMode::FirstSuggestion => !issue.replacements.is_empty() && !issue.kind.is_style(),
            });
        let text = apply(text, applied.iter().map(|i| (i.range.clone(), i.replacements[0].as_str())));
        Fixed { text, applied, remaining }
    }

    fn keeps(&self, lint: &Lint, source: &[char]) -> bool {
        let kind = Kind(lint.lint_kind);
        let original = lint.get_str(source);
        let flagged = original.trim().to_lowercase();
        if kind.is_spelling() && self.accepted.contains(&flagged) {
            return false;
        }
        if self.tone == Tone::Formal {
            return true;
        }
        if kind.is_style() || kind.is_capitalization() {
            return false;
        }
        if self.is_shorthand(lint, source, &flagged) {
            return false;
        }
        if kind.is_spelling() && recases_only(lint, &original) {
            return false;
        }
        true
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

fn recases_only(lint: &Lint, original: &str) -> bool {
    let original = original.trim().to_lowercase();
    lint.suggestions.iter().any(|suggestion| match suggestion {
        Suggestion::ReplaceWith(chars) => {
            chars.iter().collect::<String>().trim().to_lowercase() == original
        }
        Suggestion::InsertAfter(_) | Suggestion::Remove => false,
    })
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

fn issue(lint: &Lint, source: &[char], bytes: &ByteOffsets) -> Issue {
    let original: String = lint.span.get_content(source).iter().collect();
    let replacements = lint
        .suggestions
        .iter()
        .map(|s| match s {
            Suggestion::ReplaceWith(chars) => chars.iter().collect(),
            Suggestion::InsertAfter(chars) => original.chars().chain(chars.iter().copied()).collect(),
            Suggestion::Remove => String::new(),
        })
        .collect::<Vec<String>>();
    let mut deduped: Vec<String> = Vec::with_capacity(replacements.len());
    for r in replacements {
        if r != original && !deduped.contains(&r) {
            deduped.push(r);
        }
    }
    Issue {
        range: bytes.of(lint.span.start)..bytes.of(lint.span.end),
        original,
        replacements: deduped,
        kind: Kind(lint.lint_kind),
        message: lint.message.clone(),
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
        self.0.get(char_index).copied().unwrap_or(*self.0.last().unwrap_or(&0))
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
        Checker::with_options(Options { tone: Tone::Formal, ..Options::default() })
    }

    #[test]
    fn finds_a_misspelling_with_byte_ranges() {
        let mut checker = Checker::new();
        let text = "Olá! This sentense has a typo.";
        let issues = checker.check(text, Format::Plain);
        let typo = issues.iter().find(|i| i.original == "sentense").expect("flags sentense");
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

    #[test]
    fn a_long_sentence_warning_does_not_hide_real_errors() {
        let text = "This sentense keeps going and going because it just keeps adding more and more words \
            without ever stopping for a breath and it goes on for so long that the checker should call it \
            far too long to read comfortably in one go.";
        let issues = Checker::new().check(text, Format::Plain);
        assert!(issues.iter().any(|i| i.original == "sentense"), "{issues:#?}");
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
        assert!(issues.iter().any(|i| i.original.eq_ignore_ascii_case("btw")), "{issues:#?}");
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
        assert!(issues.iter().all(|i| !i.original.eq_ignore_ascii_case("kubectl")), "{issues:#?}");
        assert!(issues.iter().all(|i| !i.original.eq_ignore_ascii_case("neovim")), "{issues:#?}");
        let mut strict = formal();
        let issues = strict.check(text, Format::Plain);
        assert!(issues.iter().all(|i| !i.original.eq_ignore_ascii_case("kubectl")), "{issues:#?}");
        assert!(issues.iter().all(|i| !i.original.eq_ignore_ascii_case("neovim")), "{issues:#?}");
    }

    #[test]
    fn user_words_are_accepted_in_both_tones() {
        let text = "Ask Pedrinho about it.";
        let flagged = |checker: &mut Checker| {
            checker.check(text, Format::Plain).iter().any(|i| i.original == "Pedrinho")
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
        assert_eq!(user_words::load(&path).unwrap(), vec!["Ana".to_string(), "Pedrinho".to_string()]);
        assert!(user_words::remove(&path, "PEDRINHO").unwrap());
        assert!(!user_words::remove(&path, "Pedrinho").unwrap());
        assert_eq!(user_words::load(&path).unwrap(), vec!["Ana".to_string()]);
        std::fs::remove_dir_all(&dir).expect("cleans up the temp word file");
    }

    #[test]
    fn apply_splices_in_order_and_skips_overlaps() {
        assert_eq!(apply("abcdef", [(4..5, "E"), (0..1, "A"), (0..2, "x")]), "AbcdEf");
    }
}
