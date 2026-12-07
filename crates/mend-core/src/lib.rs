use std::collections::HashSet;
use std::ops::Range;
use std::sync::{Arc, LazyLock};

use harper_core::linting::{Lint, LintGroup, LintKind, Suggestion};
use harper_core::spell::{Dictionary, FstDictionary, MergedDictionary, MutableDictionary};
use harper_core::{DictWordMetadata, Document};

pub use harper_core::Dialect;
pub use model::{ModelKind, ModelSpec, Sensitivity};

pub mod history;
pub mod llm;
pub mod mlm;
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
    pub rule: String,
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
const ENGLISH_WORD_SHARE: usize = 35;
const COMMIT_HASH_LETTERS: usize = 7;
const PREFIXES: [&str; 11] = [
    "under", "over", "non", "pre", "mis", "dis", "sub", "re", "co", "de", "un",
];
const MIN_PREFIXED_LETTERS: usize = 6;
const PLURAL_VERBS: [&str; 3] = ["are", "were", "have"];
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
        let near: Vec<&str> = self
            .replacements
            .iter()
            .map(String::as_str)
            .filter(|replacement| edit_distance(&self.original, replacement) <= 1)
            .collect();
        let swaps: Vec<&str> = near
            .iter()
            .copied()
            .filter(|replacement| is_adjacent_swap(&self.original, replacement))
            .collect();
        let with = match swaps.as_slice() {
            [swap] => *swap,
            [] => match near.as_slice() {
                [only] => *only,
                _ => return None,
            },
            _ => return None,
        };
        if letters(&self.original) >= MIN_SPELLING_LETTERS || is_adjacent_swap(&self.original, with)
        {
            return Some(with);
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

struct Ruled {
    rule: String,
    lint: Lint,
}

fn ruled_lints(group: &mut LintGroup, document: &Document) -> Vec<Ruled> {
    group
        .organized_lints(document)
        .into_iter()
        .flat_map(|(rule, lints)| {
            lints.into_iter().map(move |lint| Ruled {
                rule: rule.clone(),
                lint,
            })
        })
        .collect()
}

fn remove_overlaps_ruled(lints: &mut Vec<Ruled>) {
    if lints.len() < 2 {
        return;
    }
    lints.sort_by_key(|ruled| ruled.lint.priority);
    lints.sort_by_key(|ruled| (ruled.lint.span.start, !0 - ruled.lint.span.end));
    let mut end = 0;
    lints.retain(|ruled| {
        if ruled.lint.span.start < end {
            return false;
        }
        end = ruled.lint.span.end;
        true
    });
}

pub struct Checker {
    linter: LintGroup,
    brazilian: Option<LintGroup>,
    dictionary: Arc<MergedDictionary>,
    tone: Tone,
    dialect: Dialect,
    accepted: HashSet<String>,
    model: Option<ModelSpec>,
}

impl Checker {
    pub fn new() -> Self {
        Self::with_options(Options::default())
    }

    pub fn with_options(options: Options) -> Self {
        model::evict(options.model.as_ref().map(|spec| spec.dir.as_path()));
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
        let brazilian = options.brazilian_rules.then(rules::pack);
        linter.config.set_rule_enabled("SplitWords", false);
        linter.config.set_rule_enabled("RoadMap", false);
        linter
            .config
            .set_rule_enabled("ExpandTimeShorthands", false);
        if options.tone == Tone::Casual {
            linter.config.set_rule_enabled("AvoidCurses", false);
            linter.config.set_rule_enabled("DiscourseMarkers", false);
            linter.config.set_rule_enabled("CompoundNouns", false);
        }
        Checker {
            linter,
            brazilian,
            dictionary,
            tone: options.tone,
            dialect: options.dialect,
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
        let mut lints = ruled_lints(&mut self.linter, &document);
        let mut brazilian = match self.brazilian.as_mut() {
            Some(pack) => ruled_lints(pack, &document),
            None => Vec::new(),
        };
        lints.retain(|ruled| self.keeps(&ruled.lint, source));
        brazilian.retain(|ruled| self.keeps(&ruled.lint, source));
        prefer_brazilian(&mut lints, &mut brazilian);
        let pack_spans: HashSet<(usize, usize)> = brazilian
            .iter()
            .map(|ruled| (ruled.lint.span.start, ruled.lint.span.end))
            .collect();
        lints.extend(brazilian);
        prefer_near_spelling(&mut lints, source);
        let (mut found, mut style): (Vec<Ruled>, Vec<Ruled>) = lints
            .into_iter()
            .partition(|ruled| !Kind(ruled.lint.lint_kind).is_style());
        remove_overlaps_ruled(&mut found);
        remove_overlaps_ruled(&mut style);
        style.retain(|style| {
            found.iter().all(|lint| {
                style.lint.span.end <= lint.lint.span.start
                    || lint.lint.span.end <= style.lint.span.start
            })
        });
        found.extend(style);
        let bytes = ByteOffsets::new(text);
        let mut issues: Vec<Issue> = found
            .iter()
            .map(|ruled| {
                let from_pack = pack_spans.contains(&(ruled.lint.span.start, ruled.lint.span.end));
                self.issue(&ruled.rule, &ruled.lint, source, &bytes, from_pack)
            })
            .collect();
        issues.sort_by_key(|i| i.range.start);
        if self.is_probably_not_english(text, &issues) {
            for issue in &mut issues {
                issue.not_english = true;
            }
        } else if let Some(spec) = self.model.clone() {
            let mut extra: Vec<Issue> = Vec::new();
            for (offset, segment) in prose_segments(text, format) {
                for mut suggested in
                    model::check_with_context(&spec, segment, self.tone, &self.accepted)
                {
                    suggested.range =
                        (suggested.range.start + offset)..(suggested.range.end + offset);
                    let overlapping: Vec<usize> = issues
                        .iter()
                        .enumerate()
                        .filter(|(_, issue)| {
                            touches(issue, &suggested)
                                || adjacent_insertion(text, issue, &suggested)
                        })
                        .map(|(index, _)| index)
                        .collect();
                    if overlapping.is_empty() {
                        extra.push(suggested);
                    } else if can_supersede(&issues, &overlapping, &suggested) {
                        for &index in overlapping.iter().rev() {
                            issues.remove(index);
                        }
                        extra.push(suggested);
                    }
                }
            }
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
                FixMode::FirstSuggestion if !issue.kind.is_style() && !issue.suggested_only => {
                    if issue.not_english {
                        None
                    } else {
                        issue
                            .preselected()
                            .map(str::to_string)
                            .or_else(|| issue.replacements.first().cloned())
                    }
                }
                FixMode::FirstSuggestion => None,
            }
            .filter(|_| !text[issue.range.clone()].contains('\n'));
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

    fn issue(
        &self,
        rule: &str,
        lint: &Lint,
        source: &[char],
        bytes: &ByteOffsets,
        from_pack: bool,
    ) -> Issue {
        let original: String = lint.span.get_content(source).iter().collect();
        let replacements = lint
            .suggestions
            .iter()
            .map(|s| match s {
                Suggestion::ReplaceWith(chars) => {
                    match_case(&original, &chars.iter().collect::<String>())
                }
                Suggestion::InsertAfter(chars) => {
                    let inserted: String = chars.iter().collect();
                    let inserted = match casing_of(&original) {
                        Casing::Upper => inserted.to_uppercase(),
                        _ => inserted,
                    };
                    original.chars().chain(inserted.chars()).collect()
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
            let contraction = match_case(&original, "it's the");
            deduped.retain(|r| *r != contraction);
            deduped.insert(0, contraction);
        }
        Issue {
            range: bytes.of(lint.span.start)..bytes.of(lint.span.end),
            original,
            replacements: deduped,
            kind: Kind(lint.lint_kind),
            message: lint.message.clone(),
            rule: rule.to_string(),
            proper: self.proper_replacement(lint),
            not_english: false,
            suggested_only: self.only_as_a_choice(lint, source, from_pack),
        }
    }

    fn only_as_a_choice(&self, lint: &Lint, source: &[char], from_pack: bool) -> bool {
        if sits_in_technical_span(lint, source) {
            return true;
        }
        let original = lint.get_str(source);
        let replacements = spellings(lint);
        if rewrites_a_path_or_unit(&replacements) {
            return true;
        }
        if from_pack {
            return false;
        }
        let kind = Kind(lint.lint_kind);
        if kind.is_word_choice() {
            return true;
        }
        if kind.is_spelling() && self.speaks_another_dialect(&original.trim().to_lowercase()) {
            return true;
        }
        if self.tone == Tone::Casual && hyphenation_only(&original, &replacements) {
            return true;
        }
        drops_the_s_after_a_quantifier(lint, source, &original, &replacements)
            || drops_the_s_before_a_plural_verb(lint, source, &original, &replacements)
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
        if lint.suggestions.is_empty() || crosses_a_line_break(lint, source) {
            return false;
        }
        let kind = Kind(lint.lint_kind);
        let original = lint.get_str(source);
        let flagged = original.trim().to_lowercase();
        if flagged == "it's" && next_word_is(lint, source, "half") {
            return false;
        }
        if kind.is_spelling() {
            if self.accepted.contains(&flagged)
                || self.accepts_inflection(&flagged)
                || self.decomposes_by_prefix(&flagged)
                || is_handle_or_version(lint, source, &flagged)
                || is_commit_hash(lint, source)
            {
                return false;
            }
            if self.tone == Tone::Casual && self.speaks_another_dialect(&flagged) {
                return false;
            }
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
        let collapsed = collapse_repeats(flagged);
        if collapsed == flagged {
            return false;
        }
        if STRETCHABLE.contains(&collapsed.as_str())
            || ABBREVIATIONS_SET.contains(&collapsed)
            || CONTRACTIONS_SET.contains(&collapsed)
        {
            return true;
        }
        has_letter_run(flagged, 3) && self.is_known_word(&collapsed)
    }

    fn accepts_inflection(&self, flagged: &str) -> bool {
        ["'s", "\u{2019}s", "s", "es"].iter().any(|suffix| {
            flagged
                .strip_suffix(suffix)
                .is_some_and(|stem| !stem.is_empty() && self.accepted.contains(stem))
        })
    }

    fn speaks_another_dialect(&self, flagged: &str) -> bool {
        let word: Vec<char> = flagged.chars().collect();
        self.dictionary
            .get_word_metadata(&word)
            .is_some_and(|meta| {
                !meta.dialects.is_empty() && !meta.dialects.is_dialect_enabled_strict(self.dialect)
            })
    }

    fn is_known_word(&self, word: &str) -> bool {
        let word = word.trim().to_lowercase();
        if word.is_empty() {
            return false;
        }
        if self.accepted.contains(&word) || self.accepts_inflection(&word) {
            return true;
        }
        let word: Vec<char> = word.chars().collect();
        self.dictionary.get_word_metadata(&word).is_some()
    }

    fn is_known_or_inflected(&self, word: &str) -> bool {
        if word.chars().count() < 3 {
            return false;
        }
        if self.is_known_word(word) {
            return true;
        }
        ["ing", "ed", "es", "s"].iter().any(|suffix| {
            word.strip_suffix(suffix).is_some_and(|stem| {
                stem.chars().count() >= 3
                    && (self.is_known_word(stem)
                        || (*suffix == "ing" && self.is_known_word(&format!("{stem}e"))))
            })
        })
    }

    fn is_a_doubled_letter_typo(&self, word: &str) -> bool {
        let chars: Vec<char> = word.chars().collect();
        (0..chars.len()).any(|index| {
            let mut doubled = chars.clone();
            doubled.insert(index, chars[index]);
            if self.is_known_word(&doubled.iter().collect::<String>()) {
                return true;
            }
            if index + 1 < chars.len() && chars[index] == chars[index + 1] {
                let mut undoubled = chars.clone();
                undoubled.remove(index);
                if self.is_known_word(&undoubled.iter().collect::<String>()) {
                    return true;
                }
            }
            false
        })
    }

    fn decomposes_by_prefix(&self, word: &str) -> bool {
        let word = word.trim().to_lowercase();
        if word.chars().count() < MIN_PREFIXED_LETTERS || !word.chars().all(char::is_alphabetic) {
            return false;
        }
        if !PREFIXES.iter().any(|prefix| word.starts_with(prefix)) {
            return false;
        }
        let splits = PREFIXES.iter().any(|prefix| {
            word.strip_prefix(prefix)
                .is_some_and(|rest| self.is_known_or_inflected(rest))
        });
        splits && !self.is_a_doubled_letter_typo(&word)
    }

    fn is_english_anchor(&self, word: &str) -> bool {
        let word = word.trim().to_lowercase();
        if self.accepted.contains(&word) || self.accepts_inflection(&word) {
            return true;
        }
        let word: Vec<char> = word.chars().collect();
        self.dictionary
            .get_word_metadata(&word)
            .is_some_and(|meta| {
                !meta
                    .noun
                    .as_ref()
                    .and_then(|noun| noun.is_proper)
                    .unwrap_or(false)
            })
    }

    fn is_probably_not_english(&self, text: &str, issues: &[Issue]) -> bool {
        let mut words = 0;
        let mut anchors = 0;
        for word in words_of(text) {
            words += 1;
            if self.is_english_anchor(word) {
                anchors += 1;
            }
        }
        if words == 0 || anchors * 100 >= words * ENGLISH_WORD_SHARE {
            return false;
        }
        issues.iter().any(|issue| issue.kind.is_spelling())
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

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '\'' || c == '\u{2019}' || c == '-'
}

fn words_of(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !is_word_char(c))
        .filter(|token| token.chars().any(char::is_alphabetic))
}

fn word_before(start: usize, source: &[char]) -> Option<String> {
    let mut end = start.min(source.len());
    while end > 0 && !is_word_char(source[end - 1]) {
        end -= 1;
    }
    let mut begin = end;
    while begin > 0 && is_word_char(source[begin - 1]) {
        begin -= 1;
    }
    (begin < end).then(|| source[begin..end].iter().collect::<String>().to_lowercase())
}

fn touches(issue: &Issue, suggested: &Issue) -> bool {
    if suggested.range.is_empty() {
        suggested.range.start >= issue.range.start && suggested.range.start <= issue.range.end
    } else {
        suggested.range.start < issue.range.end && issue.range.start < suggested.range.end
    }
}

fn adjacent_insertion(text: &str, issue: &Issue, suggested: &Issue) -> bool {
    if !suggested.range.is_empty() {
        return false;
    }
    let at = suggested.range.start;
    if at > issue.range.end && at <= text.len() {
        text[issue.range.end..at]
            .bytes()
            .all(|byte| byte.is_ascii_whitespace())
    } else if at < issue.range.start && issue.range.start <= text.len() {
        text[at..issue.range.start]
            .bytes()
            .all(|byte| byte.is_ascii_whitespace())
    } else {
        false
    }
}

fn can_supersede(issues: &[Issue], overlapping: &[usize], suggested: &Issue) -> bool {
    if overlapping.is_empty() {
        return false;
    }
    if suggested.rule == "Model" {
        return overlapping.iter().all(|&index| {
            let existing = &issues[index];
            existing.rule == "MassNouns"
                && suggested.range.start <= existing.range.start
                && suggested.range.end >= existing.range.end
                && suggested.range.len() > existing.range.len()
        });
    }
    if suggested.rule == "Context" {
        return overlapping.iter().all(|&index| {
            let existing = &issues[index];
            existing.rule == "NounVerbConfusion" && existing.range == suggested.range
        });
    }
    false
}

fn next_word_is(lint: &Lint, source: &[char], expected: &str) -> bool {
    let mut start = lint.span.end;
    while start < source.len() && source[start].is_whitespace() {
        start += 1;
    }
    let mut end = start;
    while end < source.len() && is_word_char(source[end]) {
        end += 1;
    }
    end > start
        && source[start..end]
            .iter()
            .collect::<String>()
            .eq_ignore_ascii_case(expected)
}

fn crosses_a_line_break(lint: &Lint, source: &[char]) -> bool {
    lint.get_ch(source).iter().any(|c| *c == '\n' || *c == '\r')
}

fn spellings(lint: &Lint) -> Vec<String> {
    lint.suggestions
        .iter()
        .map(|suggestion| match suggestion {
            Suggestion::ReplaceWith(chars) => chars.iter().collect(),
            Suggestion::InsertAfter(chars) => chars.iter().collect(),
            Suggestion::Remove => String::new(),
        })
        .collect()
}

fn without_separators(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, ' ' | '-' | '\u{2010}' | '\u{2011}'))
        .collect::<String>()
        .to_lowercase()
}

fn hyphenation_only(original: &str, replacements: &[String]) -> bool {
    let normalized = without_separators(original);
    !normalized.is_empty()
        && replacements.iter().any(|replacement| {
            (original.contains('-') || replacement.contains('-'))
                && without_separators(replacement) == normalized
        })
}

fn is_plural_quantifier(word: &str) -> bool {
    matches!(
        word,
        "many"
            | "several"
            | "few"
            | "both"
            | "these"
            | "those"
            | "multiple"
            | "various"
            | "numerous"
            | "countless"
            | "dozens"
            | "hundreds"
            | "thousands"
            | "tons"
            | "lots"
            | "one"
            | "two"
            | "three"
            | "four"
            | "five"
            | "six"
            | "seven"
            | "eight"
            | "nine"
            | "ten"
    )
}

fn drops_the_s_after_a_quantifier(
    lint: &Lint,
    source: &[char],
    original: &str,
    replacements: &[String],
) -> bool {
    let word = original.trim();
    if replacements.len() != 1 || word.is_empty() || word.chars().any(char::is_whitespace) {
        return false;
    }
    let Some(stem) = word.strip_suffix('s').or_else(|| word.strip_suffix('S')) else {
        return false;
    };
    if !replacements[0].trim().eq_ignore_ascii_case(stem) {
        return false;
    }
    let Some(previous) = word_before(lint.span.start, source) else {
        return false;
    };
    is_plural_quantifier(&previous) || previous.chars().all(|c| c.is_ascii_digit())
}

fn word_after(start: usize, source: &[char]) -> Option<String> {
    let mut begin = start.min(source.len());
    while begin < source.len() && !is_word_char(source[begin]) {
        begin += 1;
    }
    let mut end = begin;
    while end < source.len() && is_word_char(source[end]) {
        end += 1;
    }
    (begin < end).then(|| source[begin..end].iter().collect::<String>().to_lowercase())
}

fn drops_the_s_before_a_plural_verb(
    lint: &Lint,
    source: &[char],
    original: &str,
    replacements: &[String],
) -> bool {
    let word = original.trim();
    if replacements.len() != 1 || word.is_empty() || word.chars().any(char::is_whitespace) {
        return false;
    }
    let Some(stem) = word.strip_suffix('s').or_else(|| word.strip_suffix('S')) else {
        return false;
    };
    if !replacements[0].trim().eq_ignore_ascii_case(stem) {
        return false;
    }
    word_after(lint.span.end, source).is_some_and(|next| PLURAL_VERBS.contains(&next.as_str()))
}

fn sits_in_technical_span(lint: &Lint, source: &[char]) -> bool {
    let before = lint
        .span
        .start
        .checked_sub(1)
        .and_then(|i| source.get(i))
        .copied();
    let after = source.get(lint.span.end).copied();
    let next = source.get(lint.span.end + 1).copied();
    if matches!(before, Some('/') | Some('\\') | Some('.')) {
        return true;
    }
    if matches!(after, Some('/') | Some('\\')) {
        return true;
    }
    if after == Some('.') && next.is_some_and(|c| c.is_alphabetic()) {
        return true;
    }
    before.is_some_and(|c| c.is_ascii_digit()) && after.is_none_or(|c| !c.is_alphanumeric())
}

fn rewrites_a_path_or_unit(replacements: &[String]) -> bool {
    replacements.iter().any(|replacement| {
        let replacement = replacement.trim();
        replacement.contains(['/', '\\'])
            || replacement.split_once('.').is_some_and(|(_, extension)| {
                extension.chars().next().is_some_and(char::is_alphabetic)
            })
            || replacement
                .chars()
                .zip(replacement.chars().skip(1))
                .any(|(number, unit)| number.is_ascii_digit() && unit.is_alphabetic())
    })
}

fn is_commit_hash(lint: &Lint, source: &[char]) -> bool {
    let mut start = lint.span.start.min(source.len());
    while start > 0 && source[start - 1].is_ascii_alphanumeric() {
        start -= 1;
    }
    let mut end = lint.span.end.min(source.len());
    while end < source.len() && source[end].is_ascii_alphanumeric() {
        end += 1;
    }
    let run: Vec<char> = source[start..end].to_vec();
    run.len() >= COMMIT_HASH_LETTERS
        && run.iter().all(char::is_ascii_hexdigit)
        && run.iter().any(char::is_ascii_digit)
        && run.iter().any(char::is_ascii_alphabetic)
}

fn prefer_brazilian(builtin: &mut Vec<Ruled>, brazilian: &mut Vec<Ruled>) {
    if brazilian.is_empty() {
        return;
    }
    remove_overlaps_ruled(brazilian);
    builtin.retain(|ruled| {
        !brazilian.iter().any(|br| {
            spans_touch(
                (br.lint.span.start, br.lint.span.end),
                (ruled.lint.span.start, ruled.lint.span.end),
            )
        })
    });
}

fn spans_touch(a: (usize, usize), b: (usize, usize)) -> bool {
    if a.0 == a.1 {
        a.0 >= b.0 && a.0 <= b.1
    } else if b.0 == b.1 {
        b.0 >= a.0 && b.0 <= a.1
    } else {
        a.0 < b.1 && b.0 < a.1
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Casing {
    Lower,
    Title,
    Upper,
    Mixed,
}

fn casing_of(word: &str) -> Casing {
    let letters: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.is_empty() {
        return Casing::Mixed;
    }
    if letters.len() > 1 && letters.iter().all(|c| c.is_uppercase()) {
        return Casing::Upper;
    }
    if letters.iter().all(|c| c.is_lowercase()) {
        return Casing::Lower;
    }
    if letters[0].is_uppercase() && letters[1..].iter().all(|c| c.is_lowercase()) {
        return Casing::Title;
    }
    Casing::Mixed
}

fn recast(word: &str, casing: Casing) -> String {
    match casing {
        Casing::Lower => word.to_lowercase(),
        Casing::Upper => word.to_uppercase(),
        Casing::Title => {
            let mut out = String::with_capacity(word.len());
            let mut raised = false;
            for c in word.to_lowercase().chars() {
                if !raised && c.is_alphabetic() {
                    out.extend(c.to_uppercase());
                    raised = true;
                } else {
                    out.push(c);
                }
            }
            out
        }
        Casing::Mixed => word.to_string(),
    }
}

pub(crate) fn match_case(original: &str, replacement: &str) -> String {
    let words: Vec<&str> = original.split_whitespace().collect();
    if words.len() < 2 || replacement.is_empty() {
        return replacement.to_string();
    }
    let last = words[words.len() - 1];
    let mut out = String::with_capacity(replacement.len());
    for (index, piece) in replacement.split(' ').enumerate() {
        if index > 0 {
            out.push(' ');
        }
        let word = words.get(index).copied().unwrap_or(last);
        out.push_str(&recast(piece, casing_of(word)));
    }
    out
}

fn prose_segments(text: &str, format: Format) -> Vec<(usize, &str)> {
    if format == Format::Plain {
        return vec![(0, text)];
    }
    let mut segments: Vec<(usize, &str)> = Vec::new();
    let mut start = 0;
    for (begin, end) in code_ranges(text) {
        if begin > start {
            segments.push((start, &text[start..begin]));
        }
        start = start.max(end);
    }
    if start < text.len() {
        segments.push((start, &text[start..]));
    }
    segments.retain(|(_, segment)| segment.chars().any(char::is_alphabetic));
    segments
}

fn code_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut fence: Option<(usize, char)> = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
        let ticks = marker.map_or(0, |m| trimmed.chars().take_while(|c| *c == m).count());
        let marker = marker.filter(|_| ticks >= 3);
        if let Some(marker) = marker {
            match fence {
                None => fence = Some((offset, marker)),
                Some((start, open)) if open == marker => {
                    ranges.push((start, offset + line.len()));
                    fence = None;
                }
                Some(_) => {}
            }
        } else if fence.is_none() {
            ranges.extend(inline_code_ranges(line, offset));
        }
        offset += line.len();
    }
    if let Some((start, _)) = fence {
        ranges.push((start, text.len()));
    }
    ranges
}

fn inline_code_ranges(line: &str, offset: usize) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut ranges = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'`' {
            at += 1;
            continue;
        }
        let open = at;
        while at < bytes.len() && bytes[at] == b'`' {
            at += 1;
        }
        let ticks = at - open;
        let mut closing = at;
        while closing < bytes.len() {
            if bytes[closing] != b'`' {
                closing += 1;
                continue;
            }
            let run = closing;
            while closing < bytes.len() && bytes[closing] == b'`' {
                closing += 1;
            }
            if closing - run == ticks {
                ranges.push((offset + open, offset + closing));
                at = closing;
                break;
            }
        }
        if closing >= bytes.len() {
            at = bytes.len();
        }
    }
    ranges
}

fn prefer_near_spelling(lints: &mut Vec<Ruled>, source: &[char]) {
    let near: Vec<(usize, usize, String)> = lints
        .iter()
        .filter(|ruled| Kind(ruled.lint.lint_kind).is_spelling())
        .filter_map(|ruled| match ruled.lint.suggestions.first() {
            Some(Suggestion::ReplaceWith(chars)) => Some((
                ruled.lint.span.start,
                ruled.lint.span.end,
                chars.iter().collect::<String>(),
            )),
            _ => None,
        })
        .collect();
    if near.is_empty() {
        return;
    }
    lints.retain(|ruled| {
        let lint = &ruled.lint;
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
    matches!(lead, Some('#') | Some('@'))
        || is_version_token(flagged)
        || is_community_prefix(lint, source, flagged)
}

fn is_community_prefix(lint: &Lint, source: &[char], flagged: &str) -> bool {
    let lead = lint.span.start.checked_sub(1).and_then(|i| source.get(i));
    matches!(flagged, "r" | "u")
        && source.get(lint.span.end) == Some(&'/')
        && lead.is_none_or(|c| !c.is_alphanumeric())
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
    lint.suggestions
        .iter()
        .any(|suggestion| matches!(suggestion, Suggestion::InsertAfter(chars) if chars == &[' ', 't', 'o']))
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
        if range.start < at || range.end < range.start || text.get(range.clone()).is_none() {
            continue;
        }
        out.push_str(&text[at..range.start]);
        out.push_str(with);
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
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

    #[test]
    fn apply_skips_edits_that_do_not_fit_the_text() {
        let text = "não sei";
        let out = apply(text, [(0..12, "x"), (2..3, "y"), (5..8, "know")]);
        assert_eq!(out, "não know");
    }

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
    fn community_prefixes_are_not_misspellings() {
        for text in [
            "people in r/drumkits love it",
            "ask u/someone about it",
            "R/rust is a good place",
        ] {
            let issues = Checker::new().check(text, Format::Plain);
            assert!(
                issues
                    .iter()
                    .all(|i| !matches!(i.original.as_str(), "r" | "u" | "R")),
                "{text:?}: {issues:#?}"
            );
        }
        let issues = Checker::new().check("the bar/r value", Format::Plain);
        assert!(issues.iter().all(|i| i.original != "bar"), "{issues:#?}");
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
        let (casual, strict) = casual_and_formal("UUUUuuuuu PLEEEEEEASE");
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
    fn a_transposition_wins_over_an_equally_close_substitution() {
        let mut checker = Checker::new();
        assert_eq!(
            preselection(&mut checker, "we discussed abuot the plan", "abuot").as_deref(),
            Some("about")
        );
        assert_eq!(
            checker
                .fix("we discussed abuot the plan", Format::Plain, FixMode::Safe)
                .text,
            "we discussed about the plan"
        );
    }

    #[test]
    fn equally_close_spellings_wait_for_the_user() {
        let mut checker = Checker::new();
        let text = "i need acess to the repo";
        assert_eq!(preselection(&mut checker, text, "acess"), None);
        let fixed = checker.fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, text);
        let acess = fixed
            .remaining
            .iter()
            .find(|issue| issue.original == "acess")
            .expect("acess is still offered");
        assert!(
            acess.replacements.iter().any(|with| with == "access"),
            "{acess:#?}"
        );
    }

    #[test]
    fn an_inserted_word_follows_the_casing_of_the_original() {
        let mut checker = Checker::new();
        for (text, fixed) in [
            ("I NEED TALK TO HIM", "NEED TO"),
            ("i need talk to him", "need to"),
            ("I Need Talk To Him", "Need to"),
        ] {
            let issues = checker.check(text, Format::Plain);
            let need = issues
                .iter()
                .find(|issue| issue.original.eq_ignore_ascii_case("need"))
                .unwrap_or_else(|| panic!("{text} flags need"));
            assert_eq!(need.replacements, vec![fixed.to_string()], "{need:#?}");
        }
    }

    #[test]
    fn every_issue_slices_back_to_its_own_text() {
        let mut checker = Checker::new();
        for (text, format) in [
            ("Olá, não sei. This sentense has a typo.", Format::Plain),
            (
                "emoji 😀 family 👨\u{200d}👩\u{200d}👧 wrold",
                Format::Plain,
            ),
            ("café\u{301} sentense\r\nand wrold\r\n", Format::Plain),
            (
                "## Não é tão simples\n\nwrold `inline` sentense\n",
                Format::Markdown,
            ),
        ] {
            for issue in checker.check(text, format) {
                assert!(text.is_char_boundary(issue.range.start), "{issue:#?}");
                assert!(text.is_char_boundary(issue.range.end), "{issue:#?}");
                assert_eq!(&text[issue.range.clone()], issue.original, "{issue:#?}");
            }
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

    #[test]
    fn a_replacement_that_names_a_path_or_a_unit_waits_for_the_user() {
        for replacement in ["ROADMAP.md", "src/lib", "900ms", "40fps"] {
            assert!(
                rewrites_a_path_or_unit(&[replacement.to_string()]),
                "{replacement}"
            );
        }
        for replacement in ["ask", "it's", "exactly same", "the"] {
            assert!(
                !rewrites_a_path_or_unit(&[replacement.to_string()]),
                "{replacement}"
            );
        }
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
            rule: String::new(),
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
    #[test]
    fn a_short_english_sentence_with_two_typos_is_still_fixed() {
        let mut checker = Checker::new();
        let fixed = checker.fix("i recieve teh file", Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "i receive the file");
        let fixed = checker.fix("this sentense is rong", Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "this sentence is rong");
    }

    #[test]
    fn a_line_break_is_never_removed() {
        let mut checker = Checker::new();
        let text = "my bf is coming over\nsee u soon\n";
        let fixed = checker.fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, text, "{fixed:#?}");
        let issues = checker.check(text, Format::Plain);
        assert!(
            issues.iter().all(|i| !i.original.contains('\n')),
            "{issues:#?}"
        );
    }

    #[test]
    fn the_other_dialects_spellings_are_accepted_in_casual_tone() {
        let mut casual = Checker::new();
        for text in [
            "my favourite colour is blue",
            "i travelled and organised it",
        ] {
            let issues = casual.check(text, Format::Plain);
            assert!(issues.is_empty(), "{text}\n{issues:#?}");
        }
        let mut strict = formal();
        let fixed = strict.fix("my favourite colour is blue", Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "my favourite colour is blue");
        let issues = strict.check("my favourite colour is blue", Format::Plain);
        let favourite = issues
            .iter()
            .find(|i| i.original == "favourite")
            .expect("formal keeps the lint");
        assert_eq!(favourite.preselected(), None, "{favourite:#?}");
    }

    #[test]
    fn plurals_and_possessives_of_accepted_words_are_not_flagged() {
        let words = vec!["Pedrinho".to_string()];
        let mut checker = Checker::with_options(Options {
            words,
            ..Options::default()
        });
        for (text, flagged) in [
            ("two Pedrinhos came", "Pedrinhos"),
            ("Pedrinho's laptop", "Pedrinho's"),
            ("kubectl's config", "kubectl's"),
        ] {
            let issues = checker.check(text, Format::Plain);
            assert!(
                issues.iter().all(|i| i.original != flagged),
                "{text}\n{issues:#?}"
            );
        }
        assert_eq!(
            checker
                .fix("two Pedrinhos came", Format::Plain, FixMode::Safe)
                .text,
            "two Pedrinhos came"
        );
    }

    #[test]
    fn triple_letters_do_not_hide_a_misspelling() {
        let mut checker = Checker::new();
        for (text, flagged) in [
            ("that was posssible after all", "posssible"),
            ("i need a succeess here", "succeess"),
        ] {
            let issues = checker.check(text, Format::Plain);
            assert!(
                issues.iter().any(|i| i.original == flagged),
                "{text}\n{issues:#?}"
            );
        }
    }

    #[test]
    fn stretchable_slang_is_still_accepted() {
        let issues = Checker::new().check("sooo good, nooo way, yesss please", Format::Plain);
        assert!(issues.is_empty(), "{issues:#?}");
    }

    #[test]
    fn filenames_and_units_are_never_rewritten() {
        let mut checker = Checker::new();
        for text in [
            "fyi the release notes are in ROADMAP.md",
            "it went from 900ms to 40ms",
        ] {
            assert_eq!(
                checker.fix(text, Format::Plain, FixMode::Safe).text,
                text,
                "{text}"
            );
            let issues = checker.check(text, Format::Plain);
            assert!(
                issues.iter().all(|i| i.preselected().is_none()),
                "{issues:#?}"
            );
        }
        let issues = checker.check("the roadmap is in the readme", Format::Plain);
        assert!(issues.is_empty(), "{issues:#?}");
    }

    #[test]
    fn a_brazilian_pack_rule_is_preselected_and_applied() {
        let mut checker = Checker::new();
        for (text, fixed) in [
            ("The people is happy.", "The people are happy."),
            ("Can you say me the time?", "Can you tell me the time?"),
            (
                "I made a question about the deploy.",
                "I asked a question about the deploy.",
            ),
            (
                "She assisted the movie twice.",
                "She watched the movie twice.",
            ),
        ] {
            assert_eq!(
                checker.fix(text, Format::Plain, FixMode::Safe).text,
                fixed,
                "{text}"
            );
        }
        let issues = checker.check("I made a question about the deploy.", Format::Plain);
        let made = issues
            .iter()
            .find(|i| i.original == "made")
            .expect("made is flagged");
        assert!(made.kind.is_word_choice(), "{made:#?}");
        assert_eq!(made.preselected(), Some("asked"), "{made:#?}");
    }

    #[test]
    fn every_issue_names_the_rule_that_produced_it() {
        let mut checker = Checker::new();
        let issues = checker.check("This is an test.", Format::Plain);
        let an = issues
            .iter()
            .find(|i| i.original == "an")
            .expect("an is flagged");
        assert_eq!(an.rule, "AnA", "{an:#?}");
        assert_eq!(an.kind.name(), "Miscellaneous", "{an:#?}");
        let issues = checker.check("i wrote colateral in my notes", Format::Plain);
        let spelling = issues
            .iter()
            .find(|i| i.original == "colateral")
            .expect("colateral is flagged");
        assert_eq!(spelling.rule, "SpellCheck", "{spelling:#?}");
        for (text, rule) in [
            ("I have 25 years", "BrHaveYears"),
            ("Can you explain me how it works?", "BrExplainMe"),
            ("We discussed about the roadmap.", "BrDiscussAbout"),
        ] {
            let issues = checker.check(text, Format::Plain);
            assert!(
                issues.iter().any(|issue| issue.rule == rule),
                "{text} comes from {rule}: {issues:#?}"
            );
        }
    }

    #[test]
    fn the_model_issues_are_named_after_the_model() {
        let Some(mut checker) = with_model() else {
            return;
        };
        let issues = checker.check("he dont like it", Format::Plain);
        let suggested: Vec<&Issue> = issues.iter().filter(|issue| issue.suggested_only).collect();
        assert!(!suggested.is_empty(), "{issues:#?}");
        assert!(
            suggested.iter().all(|issue| issue.rule == "Model"),
            "{suggested:#?}"
        );
    }

    #[test]
    fn a_commit_hash_is_not_a_misspelling() {
        let issues = Checker::new().check("see commit 3f2a9c1 for details", Format::Plain);
        assert!(issues.iter().all(|i| !i.kind.is_spelling()), "{issues:#?}");
    }

    #[test]
    fn hyphenation_style_changes_wait_for_the_user_in_casual_tone() {
        let mut checker = Checker::new();
        let fixed = checker.fix("the page seems out of date", Format::Plain, FixMode::Safe);
        assert!(!fixed.text.contains("out-of-date"), "{fixed:#?}");
        let fixed = checker.fix("so i re-ran it", Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "so i re-ran it");
        let fixed = checker.fix("i learn alot every day", Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "i learn a lot every day");
    }

    #[test]
    fn a_word_built_from_a_prefix_is_not_a_misspelling() {
        let mut checker = Checker::new();
        for text in [
            "The box is still unclosed.",
            "That pull request is unmerged.",
            "We had to reindex the table.",
            "The prebuilt binary works.",
            "nonblocking sockets are faster",
            "reprioritize the backlog",
            "unsanitized input is a risk",
            "misconfigured nginx is common",
        ] {
            let issues = checker.check(text, Format::Plain);
            assert!(
                issues.iter().all(|issue| !issue.kind.is_spelling()),
                "{text}\n{issues:#?}"
            );
            assert_eq!(
                checker.fix(text, Format::Plain, FixMode::Safe).text,
                text,
                "{text}"
            );
        }
        assert_eq!(
            checker
                .fix("i recieve teh file", Format::Plain, FixMode::Safe)
                .text,
            "i receive the file"
        );
    }

    #[test]
    fn the_contraction_follows_the_original_casing() {
        let mut checker = Checker::new();
        assert_eq!(
            checker
                .fix("Its the best one.", Format::Plain, FixMode::Safe)
                .text,
            "It's the best one."
        );
        assert_eq!(
            checker
                .fix("wake up its the 1st", Format::Plain, FixMode::Safe)
                .text,
            "wake up it's the 1st"
        );
    }

    #[test]
    fn a_mass_noun_is_not_singularised_before_a_plural_verb() {
        let mut checker = Checker::new();
        for text in [
            "The informations are correct.",
            "The feedbacks were useful.",
            "The softwares have bugs.",
        ] {
            assert_eq!(
                checker.fix(text, Format::Plain, FixMode::Safe).text,
                text,
                "{text}"
            );
            let issues = checker.check(text, Format::Plain);
            let singular: Vec<&Issue> = issues
                .iter()
                .filter(|issue| {
                    issue.replacements.iter().any(|with| {
                        matches!(with.as_str(), "information" | "feedback" | "software")
                    })
                })
                .collect();
            assert!(!singular.is_empty(), "{issues:#?}");
            assert!(
                singular.iter().all(|issue| issue.preselected().is_none()),
                "{issues:#?}"
            );
        }
    }

    #[test]
    fn a_mass_noun_after_a_plural_quantifier_waits_for_the_user() {
        let mut checker = Checker::new();
        for text in [
            "We installed two softwares yesterday.",
            "There are several softwares on the market.",
        ] {
            assert_eq!(
                checker.fix(text, Format::Plain, FixMode::Safe).text,
                text,
                "{text}"
            );
        }
        assert_eq!(
            checker
                .fix(
                    "I have many feedbacks to read.",
                    Format::Plain,
                    FixMode::Safe,
                )
                .text,
            "I have a lot of feedback to read."
        );
    }

    #[test]
    fn multi_word_replacements_follow_the_words_casing() {
        assert_eq!(match_case("Am Agree", "agree"), "Agree");
        assert_eq!(match_case("Am Use To", "Am Used to"), "Am Used To");
        assert_eq!(match_case("I was", "I've been"), "I've been");
        assert_eq!(match_case("EXATCLY SAME", "exactly same"), "EXACTLY SAME");
        let mut checker = Checker::new();
        let fixed = checker.fix(
            "Why I Am Agree With The Plan.",
            Format::Plain,
            FixMode::Safe,
        );
        assert!(!fixed.text.contains("AgRee"), "{fixed:#?}");
        assert!(fixed.text.contains("Agree"), "{fixed:#?}");
    }

    #[test]
    fn the_brazilian_pack_wins_a_builtin_overlap() {
        let issues = Checker::new().check("We discussed about the roadmap.", Format::Plain);
        assert!(
            issues.iter().any(|i| i.message.contains("direct object")),
            "{issues:#?}"
        );
        assert!(
            issues.iter().all(|i| !i.message.contains("redundant")),
            "{issues:#?}"
        );
    }

    #[test]
    fn markdown_code_is_left_out_of_the_model_input() {
        let text = "Here is the snippet:\n\n```js\nconst x = 1;\n```\n\nAnd `inline code` here.\n";
        let segments: Vec<&str> = prose_segments(text, Format::Markdown)
            .into_iter()
            .map(|(_, segment)| segment)
            .collect();
        assert!(
            segments.iter().any(|s| s.contains("Here is the snippet")),
            "{segments:#?}"
        );
        assert!(segments.iter().any(|s| s.contains("And")), "{segments:#?}");
        assert!(
            segments.iter().all(|s| !s.contains("const x")),
            "{segments:#?}"
        );
        assert!(
            segments.iter().all(|s| !s.contains("inline code")),
            "{segments:#?}"
        );
        assert_eq!(prose_segments(text, Format::Plain).len(), 1);
    }

    #[test]
    fn first_suggestion_mode_skips_model_guesses() {
        let Some(mut checker) = with_model() else {
            return;
        };
        let fixed = checker.fix("he dont like it", Format::Plain, FixMode::FirstSuggestion);
        assert!(
            fixed.applied.iter().all(|issue| !issue.suggested_only),
            "{:#?}",
            fixed.applied
        );
    }

    #[test]
    fn noisy_harper_lints_stay_quiet_in_casual_text() {
        let mut checker = Checker::new();
        for text in [
            "it's half past ten",
            "send it as plain text",
            "open a pr when ready",
            "docker compose is up",
            "see you in 10 mins",
        ] {
            let issues = checker.check(text, Format::Plain);
            assert!(issues.is_empty(), "{text}: {issues:#?}");
        }
    }

    #[test]
    fn new_brazilian_rules_fix_suggest_me_and_how_is_called() {
        let mut checker = Checker::new();
        assert_eq!(
            checker
                .fix("can you suggest me a movie", Format::Plain, FixMode::Safe)
                .text,
            "can you suggest a movie to me"
        );
        assert_eq!(
            checker
                .fix("how is called that thing", Format::Plain, FixMode::Safe)
                .text,
            "what is that thing called"
        );
    }

    #[test]
    fn wider_model_and_context_issues_can_supersede_narrow_harper_lints() {
        let mass = Issue {
            range: 4..16,
            original: "informations".to_string(),
            replacements: vec!["information".to_string()],
            kind: Kind(LintKind::Grammar),
            message: "mass noun".to_string(),
            rule: "MassNouns".to_string(),
            proper: false,
            not_english: false,
            suggested_only: false,
        };
        let wider = Issue {
            range: 4..20,
            original: "informations are".to_string(),
            replacements: vec!["information is".to_string()],
            kind: Kind(LintKind::Grammar),
            message: "Grammar suggestion".to_string(),
            rule: "Model".to_string(),
            proper: false,
            not_english: false,
            suggested_only: true,
        };
        assert!(can_supersede(std::slice::from_ref(&mass), &[0], &wider));
        assert!(!can_supersede(&[wider], &[0], &mass));

        let nvc = Issue {
            range: 10..16,
            original: "weight".to_string(),
            replacements: vec!["weigh".to_string()],
            kind: Kind(LintKind::Grammar),
            message: "verb".to_string(),
            rule: "NounVerbConfusion".to_string(),
            proper: false,
            not_english: false,
            suggested_only: false,
        };
        let context = Issue {
            range: 10..16,
            original: "weight".to_string(),
            replacements: vec!["wait".to_string()],
            kind: Kind(LintKind::WordChoice),
            message: "Context suggests wait".to_string(),
            rule: "Context".to_string(),
            proper: false,
            not_english: false,
            suggested_only: true,
        };
        assert!(can_supersede(&[nvc], &[0], &context));

        let assisted = Issue {
            range: 2..10,
            original: "assisted".to_string(),
            replacements: vec!["watched".to_string()],
            kind: Kind(LintKind::WordChoice),
            message: "watch".to_string(),
            rule: "BrAssistMovie".to_string(),
            proper: false,
            not_english: false,
            suggested_only: false,
        };
        let insert_in = Issue {
            range: 11..11,
            original: String::new(),
            replacements: vec!["in ".to_string()],
            kind: Kind(LintKind::Grammar),
            message: "Suggested by local grammar model.".to_string(),
            rule: "Model".to_string(),
            proper: false,
            not_english: false,
            suggested_only: true,
        };
        assert!(adjacent_insertion(
            "i assisted a great talk",
            &assisted,
            &insert_in
        ));
        let insert_far = Issue {
            range: 19..19,
            ..insert_in
        };
        assert!(!adjacent_insertion(
            "i assisted a great talk",
            &assisted,
            &insert_far
        ));
    }
}
