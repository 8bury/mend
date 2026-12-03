use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::spell::{Dictionary, FstDictionary};
use harper_core::{Document, Token, TokenStringExt};

pub struct PluralSeems;

const VERBS: &[(&str, &str)] = &[
    ("seems", "seem"),
    ("looks", "look"),
    ("sounds", "sound"),
    ("feels", "feel"),
    ("was", "were"),
];
const SINGULAR_IN_S: &[&str] = &[
    "analysis",
    "apparatus",
    "atlas",
    "basis",
    "bonus",
    "bus",
    "campus",
    "canvas",
    "chaos",
    "crisis",
    "diabetes",
    "economics",
    "ethics",
    "gas",
    "hypothesis",
    "lens",
    "maths",
    "mathematics",
    "means",
    "measles",
    "news",
    "parenthesis",
    "physics",
    "politics",
    "series",
    "species",
    "statistics",
    "status",
    "thesis",
    "thus",
    "virus",
    "yes",
    "always",
    "sometimes",
    "whereas",
    "plus",
];
const PREPOSITIONS: &[&str] = &["in", "on", "at", "for", "with", "from", "of"];
const HEAD_PREPOSITIONS: &[&str] = &[
    "of", "with", "for", "in", "on", "to", "from", "about", "by", "between", "across", "among",
    "over", "under", "behind", "per", "during", "after", "before", "within", "without", "against",
];
const POSSESSIVES: &[&str] = &["my", "our", "your", "his", "her", "their", "its", "one's"];
const MAX_GAP: usize = 3;
const MAX_HEAD_GAP: usize = 2;

fn text(token: &Token, source: &[char]) -> String {
    token.get_str(source).to_lowercase()
}

fn next_token(tokens: &[Token], index: usize) -> Option<usize> {
    let mut cursor = index + 1;
    while cursor < tokens.len() {
        if !tokens[cursor].kind.is_whitespace() {
            return Some(cursor);
        }
        cursor += 1;
    }
    None
}

fn is_noun(word: &str) -> bool {
    FstDictionary::curated()
        .get_word_metadata_str(word)
        .is_some_and(|metadata| metadata.is_noun())
}

fn singular_form(word: &str) -> Option<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(stem) = word.strip_suffix("ies") {
        candidates.push(format!("{stem}y"));
    }
    if let Some(stem) = word.strip_suffix("es") {
        candidates.push(stem.to_owned());
    }
    if let Some(stem) = word.strip_suffix('s') {
        candidates.push(stem.to_owned());
    }
    candidates.into_iter().find(|candidate| is_noun(candidate))
}

fn is_plural_candidate(token: &Token, source: &[char]) -> bool {
    if !token.kind.is_noun() || !token.kind.is_plural_noun() || token.kind.is_mass_noun() {
        return false;
    }
    let word = text(token, source);
    if !word.ends_with('s') || SINGULAR_IN_S.contains(&word.as_str()) {
        return false;
    }
    singular_form(&word).is_some()
}

fn keeps_case(original: &str, replacement: &str) -> String {
    let capitalized = original.chars().next().is_some_and(char::is_uppercase);
    if !capitalized {
        return replacement.to_owned();
    }
    let mut chars = replacement.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn agreeing_verb(tokens: &[Token], source: &[char], subject: usize) -> Option<usize> {
    let mut cursor = subject;
    let mut gap = 0;
    let mut preposition = false;
    while let Some(next) = next_token(tokens, cursor) {
        if !tokens[next].kind.is_word() {
            return None;
        }
        let word = text(&tokens[next], source);
        if VERBS.iter().any(|(verb, _)| *verb == word) {
            return Some(next);
        }
        gap += 1;
        if gap > MAX_GAP {
            return None;
        }
        let kind = &tokens[next].kind;
        if kind.is_conjunction() || kind.is_pronoun() || kind.is_determiner() {
            return None;
        }
        if kind.is_noun() && !kind.is_plural_noun() && !preposition && !kind.is_preposition() {
            return None;
        }
        if kind.is_verb() && !kind.is_verb_lemma() {
            return None;
        }
        if kind.is_preposition() {
            if preposition || !PREPOSITIONS.contains(&word.as_str()) {
                return None;
            }
            preposition = true;
        }
        cursor = next;
    }
    None
}

fn previous_word(tokens: &[Token], index: usize) -> Option<usize> {
    let mut cursor = index;
    while cursor > 0 {
        cursor -= 1;
        if tokens[cursor].kind.is_word() {
            return Some(cursor);
        }
        if !tokens[cursor].kind.is_whitespace() {
            return None;
        }
    }
    None
}

fn inside_a_prepositional_phrase(tokens: &[Token], source: &[char], noun: usize) -> bool {
    let mut cursor = noun;
    for _ in 0..=MAX_HEAD_GAP {
        let Some(previous) = previous_word(tokens, cursor) else {
            return false;
        };
        let word = text(&tokens[previous], source);
        if HEAD_PREPOSITIONS.contains(&word.as_str()) || tokens[previous].kind.is_preposition() {
            return true;
        }
        let kind = &tokens[previous].kind;
        if !kind.is_determiner() && !POSSESSIVES.contains(&word.as_str()) {
            return false;
        }
        cursor = previous;
    }
    false
}

fn names_a_proper_name(tokens: &[Token], source: &[char], index: usize) -> bool {
    let capitalized = tokens[index]
        .get_str(source)
        .chars()
        .next()
        .is_some_and(char::is_uppercase);
    capitalized && previous_word(tokens, index).is_some()
}

impl Linter for PluralSeems {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() || !is_plural_candidate(&sentence[index], source)
                {
                    continue;
                }
                if inside_a_prepositional_phrase(sentence, source, index) {
                    continue;
                }
                if names_a_proper_name(sentence, source, index) {
                    continue;
                }
                let Some(verb) = agreeing_verb(sentence, source, index) else {
                    continue;
                };
                let word = sentence[verb].get_str(source);
                let lower = word.to_lowercase();
                let Some(base) = VERBS
                    .iter()
                    .find(|(form, _)| *form == lower)
                    .map(|(_, base)| *base)
                else {
                    continue;
                };
                lints.push(Lint {
                    span: sentence[verb].span,
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::ReplaceWith(
                        keeps_case(&word, base).chars().collect(),
                    )],
                    message: format!(
                        "`{}` is plural, so the verb is `{}`.",
                        text(&sentence[index], source),
                        base
                    ),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags `seems`, `looks`, `sounds`, `feels` and `was` after a plural subject: `the limits seem low`."
    }
}

#[cfg(test)]
mod tests {
    use super::PluralSeems;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut PluralSeems, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut PluralSeems, text),
            0,
            "PluralSeems fired on {text:?}"
        );
    }

    #[test]
    fn a_plural_subject_takes_the_plural_verb() {
        assert_eq!(fixes("the limits seems low"), ["the limits seem low"]);
        assert_eq!(fixes("the tests looks fine"), ["the tests look fine"]);
        assert_eq!(
            fixes("the numbers sounds wrong"),
            ["the numbers sound wrong"]
        );
        assert_eq!(fixes("my legs feels tired"), ["my legs feel tired"]);
        assert_eq!(
            fixes("my friends was at the party"),
            ["my friends were at the party"]
        );
    }

    #[test]
    fn a_prepositional_head_hides_the_real_subject() {
        allows("one of my friends was at the party");
        allows("a box of apples was on the table");
        allows("a group of people was waiting outside");
    }

    #[test]
    fn a_prepositional_phrase_does_not_hide_the_subject() {
        assert_eq!(
            fixes("usage limits in cc today seems to be lower"),
            ["usage limits in cc today seem to be lower"]
        );
        assert_eq!(
            fixes("the tests on main looks broken"),
            ["the tests on main look broken"]
        );
    }

    #[test]
    fn a_head_noun_hides_a_plural_modifier() {
        allows("the settings window looks way better");
        allows("the docs page seems out of date");
        allows("my tests folder looks fine");
        allows("the config files list looks complete");
    }

    #[test]
    fn other_prepositional_heads_hide_the_subject() {
        allows("the gap between the tests seems small.");
        allows("the average across the runs seems stable.");
        allows("the difference among the builds looks huge.");
        allows("the latency over the requests looks flat.");
        allows("the cost per the units seems high.");
        allows("the bug under the tests looks obvious.");
        allows("the log behind the crashes seems unreadable.");
    }

    #[test]
    fn plural_proper_names_take_a_singular_verb() {
        allows("the United States seems unstable.");
        allows("the Philippines looks great.");
        allows("the Bahamas looks beautiful.");
        allows("The United States Was fine.");
    }

    #[test]
    fn leaves_singular_and_mass_subjects_alone() {
        allows("the news seems bad");
        allows("physics seems hard");
        allows("the series seems good");
        allows("this species seems rare");
        allows("everyone seems happy");
        allows("it seems fine");
        allows("this seems fine");
        allows("the lens seems dirty");
        allows("the bus seems late");
    }

    #[test]
    fn ordinary_casual_sentences_stay_alone() {
        allows("the tests look fine");
        allows("the people seem nice");
        allows("the results were fine");
        allows("two things seem clear");
        allows("the odds seem fine");
        allows("the 90s were great");
        allows("the criteria seem clear");
        allows("the data seems fine");
        allows("my glasses seem dirty");
        allows("where are my glasses");
        allows("the news was bad");
        allows("the series was good");
        allows("his trousers seem new");
        allows("the docs page seems out of date");
        allows("the settings window looks better");
        allows("one of my friends was there");
        allows("the gap between the tests seems small");
        assert_eq!(fixes("the limits seems low"), ["the limits seem low"]);
    }

    #[test]
    fn leaves_other_sentences_alone() {
        allows("the limits seem low");
        allows("the limit seems low");
        allows("she seems happy");
        allows("the tests are broken and it seems bad");
        allows("the tests, he seems to say, are fine");
    }
}
