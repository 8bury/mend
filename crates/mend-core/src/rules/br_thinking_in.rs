use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Token, TokenStringExt};

pub struct ThinkingIn;

const THINKING: &[&str] = &["think", "thinks", "thinking", "thought"];
const MIN_GERUND: usize = 5;
const IN_ING_NOUNS: &[&str] = &[
    "accounting",
    "coding",
    "consulting",
    "engineering",
    "keeping",
    "marketing",
    "passing",
    "programming",
    "writing",
];
const MODIFIED_NOUNS: &[&str] = &["terms", "mode", "modes", "words", "context", "contexts"];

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

fn is_gerund(token: &Token, source: &[char]) -> bool {
    if !token.kind.is_verb() {
        return false;
    }
    let word = text(token, source);
    word.len() >= MIN_GERUND && word.ends_with("ing") && !IN_ING_NOUNS.contains(&word.as_str())
}

fn modifies_a_noun(tokens: &[Token], source: &[char], gerund: usize) -> bool {
    next_word(tokens, gerund)
        .is_some_and(|after| MODIFIED_NOUNS.contains(&text(&tokens[after], source).as_str()))
}

fn keeps_case(original: &str, replacement: &str) -> String {
    if original.chars().all(|character| !character.is_lowercase()) {
        return replacement.to_uppercase();
    }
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

impl Linter for ThinkingIn {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 1..sentence.len() {
                if !sentence[index].kind.is_word() || text(&sentence[index], source) != "in" {
                    continue;
                }
                let Some(thinking) = previous_word(sentence, index) else {
                    continue;
                };
                if !THINKING.contains(&text(&sentence[thinking], source).as_str()) {
                    continue;
                }
                let Some(gerund) = next_word(sentence, index) else {
                    continue;
                };
                if !is_gerund(&sentence[gerund], source) {
                    continue;
                }
                if modifies_a_noun(sentence, source, gerund) {
                    continue;
                }
                let word = sentence[index].get_str(source);
                lints.push(Lint {
                    span: sentence[index].span,
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::ReplaceWith(
                        keeps_case(&word, "about").chars().collect(),
                    )],
                    message: "Thinking about something takes `about`, not `in`.".to_owned(),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags `thinking in` before a verb ending in `-ing`: `thinking about moving`."
    }
}

#[cfg(test)]
mod tests {
    use super::ThinkingIn;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut ThinkingIn, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut ThinkingIn, text),
            0,
            "ThinkingIn fired on {text:?}"
        );
    }

    #[test]
    fn thinking_about_a_gerund_takes_about() {
        assert_eq!(
            fixes("i'm thinking in switching careers"),
            ["i'm thinking about switching careers"]
        );
        assert_eq!(
            fixes("thinking in moving abroad"),
            ["thinking about moving abroad"]
        );
        assert_eq!(
            fixes("she thinks in buying a house"),
            ["she thinks about buying a house"]
        );
        assert_eq!(
            fixes("he thought in going there yesterday"),
            ["he thought about going there yesterday"]
        );
        assert_eq!(
            fixes("Thinking in learning rust"),
            ["Thinking about learning rust"]
        );
    }

    #[test]
    fn a_language_or_a_noun_stays_in() {
        allows("thinking in english");
        allows("thinking in binary");
        allows("thinking in terms of code");
        allows("thinking in the morning");
        allows("thinking about moving");
        allows("thinking in public");
    }

    #[test]
    fn a_field_noun_or_an_idiom_stays_in() {
        allows("thinking in engineering");
        allows("i was thinking in marketing terms");
        allows("thinking in accounting");
        allows("thinking in programming");
        allows("he thought in passing that it was fine");
        allows("thinking in keeping with the rules");
        allows("i am thinking in writing today");
    }

    #[test]
    fn a_gerund_that_modifies_a_noun_stays_in() {
        allows("thinking in gaming terms");
        allows("thinking in betting terms");
        allows("thinking in trading terms");
        allows("thinking in dating terms");
        allows("thinking in fishing terms");
        allows("i was thinking in words, not images");
    }

    #[test]
    fn ordinary_casual_sentences_stay_alone() {
        allows("thinking in the shower");
        allows("thinking in terms of cost");
        allows("i keep thinking it is fine");
        allows("let me think in silence");
        allows("thinking in circles");
        allows("i was thinking in bed");
        allows("he thinks in pictures");
        allows("thinking in layers");
        allows("thinking in advance");
        allows("i am thinking in portuguese");
        allows("thinking about switching jobs");
        assert_eq!(
            fixes("i am thinking in switching jobs"),
            ["i am thinking about switching jobs"]
        );
    }

    #[test]
    fn an_all_caps_in_keeps_its_case() {
        assert_eq!(
            fixes("I AM THINKING IN SWITCHING CAREERS"),
            ["I AM THINKING ABOUT SWITCHING CAREERS"]
        );
    }
}
