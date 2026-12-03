use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Span, Token, TokenStringExt};

pub struct WaitingYou;

const WAITING: &[&str] = &["wait", "waits", "waited", "waiting"];
const OBJECT_PRONOUNS: &[&str] = &["me", "you", "him", "us", "them", "it"];

fn text(token: &Token, source: &[char]) -> String {
    token.get_str(source).to_lowercase()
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

impl Linter for WaitingYou {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() {
                    continue;
                }
                if !WAITING.contains(&text(&sentence[index], source).as_str()) {
                    continue;
                }
                let Some(pronoun) = next_word(sentence, index) else {
                    continue;
                };
                if !OBJECT_PRONOUNS.contains(&text(&sentence[pronoun], source).as_str()) {
                    continue;
                }
                if next_word(sentence, pronoun).is_some_and(|after| {
                    text(&sentence[after], source) == "out" || sentence[after].kind.is_verb()
                }) {
                    continue;
                }
                let waiting = sentence[index].get_str(source);
                let pronoun_text = sentence[pronoun].get_str(source);
                lints.push(Lint {
                    span: Span::new(sentence[index].span.start, sentence[pronoun].span.end),
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::ReplaceWith(
                        format!("{waiting} for {pronoun_text}").chars().collect(),
                    )],
                    message: format!("Waiting on something or someone takes `for`: `{waiting} for {pronoun_text}`."),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags `waiting you` and `wait me` without the `for` English keeps."
    }
}

#[cfg(test)]
mod tests {
    use super::WaitingYou;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut WaitingYou, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut WaitingYou, text),
            0,
            "WaitingYou fired on {text:?}"
        );
    }

    #[test]
    fn waiting_needs_the_for() {
        assert_eq!(fixes("i am waiting you"), ["i am waiting for you"]);
        assert_eq!(fixes("we waited them"), ["we waited for them"]);
        assert_eq!(fixes("she waits me"), ["she waits for me"]);
        assert_eq!(fixes("wait me here"), ["wait for me here"]);
        assert_eq!(fixes("Waiting it"), ["Waiting for it"]);
    }

    #[test]
    fn waiting_something_out_keeps_its_shape() {
        allows("waiting it out");
        allows("waiting you out");
        allows("wait out the storm");
    }

    #[test]
    fn other_sentences_stay_alone() {
        allows("waiting for you");
        allows("wait here");
        allows("we waited until dawn");
        allows("waiting on a friend");
    }

    #[test]
    fn ordinary_casual_sentences_stay_alone() {
        allows("i will wait here");
        allows("wait for me");
        allows("i waited all night");
        allows("wait until it loads");
        allows("waiting on the deploy");
        allows("i can't wait");
        allows("wait, you are right");
        allows("wait you said that");
        allows("waiting it out");
        allows("she waited tables for years");
        allows("he waited his turn");
        allows("wait it doesn't work");
        allows("wait, me too");
        assert_eq!(
            fixes("i will wait you in the lobby"),
            ["i will wait for you in the lobby"]
        );
    }

    #[test]
    fn a_pronoun_that_starts_its_own_clause_stays_alone() {
        allows("wait it works now");
        allows("wait you know the best part");
        allows("wait, it works now");
    }

    #[test]
    fn a_possessive_her_stays_alone() {
        allows("she waited her turn in line");
    }
}
