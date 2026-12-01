use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Punctuation, Span, Token, TokenKind, TokenStringExt};

pub struct HaveYears;

const PRONOUNS: &[&str] = &["i", "you", "he", "she", "it", "we", "they"];
const AUXILIARIES: &[&str] = &["have", "has", "had"];
const BOUNDARIES: &[&str] = &["and", "but", "old", "so", "today", "now"];

fn text(token: &Token, source: &[char]) -> String {
    token.get_str(source).to_lowercase()
}

fn word_after(tokens: &[Token], index: usize) -> Option<usize> {
    let mut cursor = index + 1;
    while cursor < tokens.len() {
        if tokens[cursor].kind.is_word() {
            return Some(cursor);
        }
        if !tokens[cursor].kind.is_whitespace() {
            return None;
        }
        cursor += 1;
    }
    None
}

fn token_after(tokens: &[Token], index: usize) -> Option<usize> {
    let mut cursor = index + 1;
    while cursor < tokens.len() {
        if !tokens[cursor].kind.is_whitespace() {
            return Some(cursor);
        }
        cursor += 1;
    }
    None
}

fn clause_end(tokens: &[Token], source: &[char], index: usize) -> Option<usize> {
    let Some(next) = token_after(tokens, index) else {
        return Some(index);
    };
    let kind = &tokens[next].kind;
    if kind.is_sentence_terminator() {
        return Some(index);
    }
    if matches!(kind, TokenKind::Punctuation(Punctuation::Comma)) {
        return Some(index);
    }
    if text(&tokens[next], source) == "old" {
        return Some(next);
    }
    if !BOUNDARIES.contains(&text(&tokens[next], source).as_str()) {
        return None;
    }
    if token_after(tokens, next).is_some_and(|after| tokens[after].kind.is_number()) {
        return None;
    }
    Some(index)
}

fn to_be(pronoun: &str, auxiliary: &str) -> &'static str {
    let past = auxiliary == "had";
    match (pronoun, past) {
        ("i", false) => "am",
        ("i", true) => "was",
        ("he" | "she" | "it", false) => "is",
        ("he" | "she" | "it", true) => "was",
        (_, false) => "are",
        (_, true) => "were",
    }
}

impl Linter for HaveYears {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() {
                    continue;
                }
                let pronoun = text(&sentence[index], source);
                if !PRONOUNS.contains(&pronoun.as_str()) {
                    continue;
                }
                let Some(auxiliary_index) = word_after(sentence, index) else {
                    continue;
                };
                let auxiliary = text(&sentence[auxiliary_index], source);
                if !AUXILIARIES.contains(&auxiliary.as_str()) {
                    continue;
                }
                let Some(number_index) = token_after(sentence, auxiliary_index) else {
                    continue;
                };
                if !sentence[number_index].kind.is_number() {
                    continue;
                }
                let Some(unit_index) = word_after(sentence, number_index) else {
                    continue;
                };
                let unit = text(&sentence[unit_index], source);
                if unit != "year" && unit != "years" {
                    continue;
                }
                let Some(end) = clause_end(sentence, source, unit_index) else {
                    continue;
                };
                let number = sentence[number_index].get_str(source);
                let replacement = format!(
                    "{} {} {} years old",
                    sentence[index].get_str(source),
                    to_be(&pronoun, &auxiliary),
                    number
                );
                lints.push(Lint {
                    span: Span::new(sentence[index].span.start, sentence[end].span.end),
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::ReplaceWith(replacement.chars().collect())],
                    message: "In English, age uses *to be*: `I am 25 years old`.".to_owned(),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags age written with `have`, where English uses `to be`: `I am 25 years old`."
    }
}

#[cfg(test)]
mod tests {
    use super::HaveYears;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut HaveYears, text)
    }

    fn allows(text: &str) {
        assert_eq!(support::lint_count(&mut HaveYears, text), 0, "HaveYears fired on {text:?}");
    }

    #[test]
    fn writes_age_with_to_be() {
        assert_eq!(
            fixes("I have 25 years and I work with software."),
            ["I am 25 years old and I work with software."]
        );
        assert_eq!(fixes("He has 30 years."), ["He is 30 years old."]);
        assert_eq!(fixes("She had 12 years."), ["She was 12 years old."]);
        assert_eq!(fixes("We had 5 years."), ["We were 5 years old."]);
        assert_eq!(
            fixes("They have 40 years, but they look young."),
            ["They are 40 years old, but they look young."]
        );
        assert_eq!(fixes("I have 30 years old."), ["I am 30 years old."]);
    }

    #[test]
    fn leaves_experience_and_durations_alone() {
        allows("I have 5 years of experience.");
        allows("I have 10 years experience.");
        allows("I have 3 years left.");
        allows("We have two years to finish.");
        allows("It has 4 years of history.");
        allows("I am 25 years old.");
        allows("The cache has 2 years of data behind it.");
        allows("We have 3 years and 4 months of runway.");
    }
}
