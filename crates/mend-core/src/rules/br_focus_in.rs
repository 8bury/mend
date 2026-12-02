use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Token, TokenStringExt};

pub struct FocusIn;

const FOCUS_FORMS: &[&str] = &[
    "focus",
    "focuses",
    "focused",
    "focusing",
    "focussed",
    "focussing",
];
const HEADS: &[&str] = &[
    "a", "an", "the", "my", "your", "his", "her", "its", "our", "their", "this", "that", "these",
    "those", "some",
];
const DEPENDENTS: &[&str] = &["a", "an", "the", "these", "those", "this", "that"];
const TIME: &[&str] = &[
    "morning",
    "afternoon",
    "evening",
    "night",
    "week",
    "weeks",
    "weekend",
    "weekends",
    "month",
    "months",
    "year",
    "years",
    "spring",
    "summer",
    "autumn",
    "fall",
    "winter",
    "future",
    "past",
    "beginning",
    "end",
    "moment",
];

fn text(token: &Token, source: &[char]) -> String {
    token.get_str(source).to_lowercase()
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

fn next_word(tokens: &[Token], index: usize) -> Option<usize> {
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

fn object_noun(tokens: &[Token], source: &[char], head: usize, word: &str) -> bool {
    let Some(object) = next_word(tokens, head) else {
        return false;
    };
    if TIME.contains(&text(&tokens[object], source).as_str()) {
        return false;
    }
    DEPENDENTS.contains(&word) || tokens[object].kind.is_noun()
}

impl Linter for FocusIn {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() || text(&sentence[index], source) != "in" {
                    continue;
                }
                let Some(verb) = previous_word(sentence, index) else {
                    continue;
                };
                if !FOCUS_FORMS.contains(&text(&sentence[verb], source).as_str()) {
                    continue;
                }
                if let Some(before) = previous_word(sentence, verb)
                    && HEADS.contains(&text(&sentence[before], source).as_str())
                {
                    continue;
                }
                let Some(head) = next_word(sentence, index) else {
                    continue;
                };
                let word = text(&sentence[head], source);
                if !HEADS.contains(&word.as_str()) || !object_noun(sentence, source, head, &word) {
                    continue;
                }
                let original = sentence[index].get_ch(source);
                lints.push(Lint {
                    span: sentence[index].span,
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::replace_with_match_case_str("on", original)],
                    message: "You `focus on` something: `focus on my academic career`.".to_owned(),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Changes `focus in` to `focus on` when a determiner and noun follow."
    }
}

#[cfg(test)]
mod tests {
    use super::FocusIn;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut FocusIn, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut FocusIn, text),
            0,
            "FocusIn fired on {text:?}"
        );
    }

    #[test]
    fn focus_in_becomes_focus_on() {
        assert_eq!(
            fixes("also i really need to focus in my academic career"),
            ["also i really need to focus on my academic career"]
        );
        assert_eq!(
            fixes("I want to focus in the product roadmap."),
            ["I want to focus on the product roadmap."]
        );
        assert_eq!(
            fixes("She focuses in her thesis."),
            ["She focuses on her thesis."]
        );
        assert_eq!(
            fixes("We are focusing in this bug today."),
            ["We are focusing on this bug today."]
        );
        assert_eq!(
            fixes("He focused in the wrong metric."),
            ["He focused on the wrong metric."]
        );
    }

    #[test]
    fn leaves_the_phrasal_and_noun_uses_alone() {
        allows("I will focus in on the details later.");
        allows("The focus in this book is clear.");
        allows("My focus in life is my family.");
        allows("A focus in the market is what we need.");
        allows("I like to focus in the morning.");
        allows("We should focus on the roadmap.");
        allows("Focus on what matters.");
        allows("I want to focus in depth on that.");
    }
}
