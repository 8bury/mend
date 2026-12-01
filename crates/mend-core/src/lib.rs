use std::ops::Range;
use std::sync::Arc;

use harper_core::linting::{Lint, LintGroup, LintKind, Linter, Suggestion};
use harper_core::spell::{FstDictionary, MergedDictionary, MutableDictionary};
use harper_core::{DictWordMetadata, Document, remove_overlaps};

pub use harper_core::Dialect;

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
}

impl Checker {
    pub fn new() -> Self {
        Self::with_vocabulary(Dialect::American, &[])
    }

    pub fn with_vocabulary(dialect: Dialect, vocabulary: &[&str]) -> Self {
        let mut dictionary = MergedDictionary::new();
        dictionary.add_dictionary(FstDictionary::curated());
        if !vocabulary.is_empty() {
            let mut own = MutableDictionary::new();
            for word in vocabulary {
                own.append_word_str(word, DictWordMetadata::default());
            }
            dictionary.add_dictionary(Arc::new(own));
        }
        let dictionary = Arc::new(dictionary);
        let linter = LintGroup::new_curated(dictionary.clone(), dialect);
        Checker { linter, dictionary }
    }

    pub fn check(&mut self, text: &str, format: Format) -> Vec<Issue> {
        let document = match format {
            Format::Plain => Document::new_plain_english(text, &*self.dictionary),
            Format::Markdown => Document::new_markdown_default(text, &*self.dictionary),
        };
        let (mut lints, mut style): (Vec<Lint>, Vec<Lint>) =
            self.linter.lint(&document).into_iter().partition(|l| !Kind(l.lint_kind).is_style());
        remove_overlaps(&mut lints);
        remove_overlaps(&mut style);
        style.retain(|s| lints.iter().all(|l| s.span.end <= l.span.start || l.span.end <= s.span.start));
        lints.extend(style);
        let bytes = ByteOffsets::new(text);
        let source = document.get_source();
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
}

impl Default for Checker {
    fn default() -> Self {
        Self::new()
    }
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
    fn vocabulary_words_are_not_flagged() {
        let text = "Ask Pedrinho about the Hyprland setup.";
        let flagged = |c: &mut Checker| c.check(text, Format::Plain).iter().any(|i| i.original == "Pedrinho");
        assert!(flagged(&mut Checker::new()));
        assert!(!flagged(&mut Checker::with_vocabulary(Dialect::American, &["Pedrinho"])));
    }

    #[test]
    fn apply_splices_in_order_and_skips_overlaps() {
        assert_eq!(apply("abcdef", [(4..5, "E"), (0..1, "A"), (0..2, "x")]), "AbcdEf");
    }
}
