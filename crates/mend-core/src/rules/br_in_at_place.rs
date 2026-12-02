use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Token, TokenStringExt};

pub struct InAtPlace;

const DETERMINERS: &[&str] = &[
    "the", "a", "an", "this", "that", "my", "our", "your", "his", "her", "their",
];
const EVENT_NOUNS: &[&str] = &[
    "party",
    "concert",
    "meetup",
    "conference",
    "festival",
    "wedding",
    "funeral",
];
const POINT_NOUNS: &[&str] = &[
    "airport",
    "station",
    "hotel",
    "restaurant",
    "office",
    "party",
    "concert",
    "venue",
    "gate",
    "entrance",
    "door",
];
const ARRIVING: &[&str] = &["arrive", "arrives", "arrived", "arriving"];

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

fn arriving_before(tokens: &[Token], source: &[char], index: usize) -> bool {
    previous_word(tokens, index)
        .is_some_and(|previous| ARRIVING.contains(&text(&tokens[previous], source).as_str()))
}

fn names_a_place(tokens: &[Token], source: &[char], index: usize) -> bool {
    let Some(determiner) = next_word(tokens, index) else {
        return false;
    };
    if !DETERMINERS.contains(&text(&tokens[determiner], source).as_str()) {
        return false;
    }
    let Some(noun) = next_word(tokens, determiner) else {
        return false;
    };
    let word = text(&tokens[noun], source);
    if EVENT_NOUNS.contains(&word.as_str()) {
        return true;
    }
    POINT_NOUNS.contains(&word.as_str()) && arriving_before(tokens, source, index)
}

impl Linter for InAtPlace {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() || text(&sentence[index], source) != "in" {
                    continue;
                }
                if !names_a_place(sentence, source, index) {
                    continue;
                }
                let original = sentence[index].get_ch(source);
                lints.push(Lint {
                    span: sentence[index].span,
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::replace_with_match_case_str("at", original)],
                    message: "An event or a place you reach takes `at`: `at the party`, `at the airport`."
                        .to_owned(),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags `in` before an event or a place you arrive at: `we met at the party`."
    }
}

#[cfg(test)]
mod tests {
    use super::InAtPlace;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut InAtPlace, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut InAtPlace, text),
            0,
            "InAtPlace fired on {text:?}"
        );
    }

    #[test]
    fn an_event_takes_at() {
        assert_eq!(
            fixes("we met in the party last night"),
            ["we met at the party last night"]
        );
        assert_eq!(
            fixes("it was my first time in a concert"),
            ["it was my first time at a concert"]
        );
        assert_eq!(
            fixes("i saw her in the conference"),
            ["i saw her at the conference"]
        );
        assert_eq!(
            fixes("we talked in the meetup"),
            ["we talked at the meetup"]
        );
    }

    #[test]
    fn arriving_somewhere_takes_at() {
        assert_eq!(
            fixes("i arrived in the airport late"),
            ["i arrived at the airport late"]
        );
        assert_eq!(
            fixes("she arrives in the office early"),
            ["she arrives at the office early"]
        );
        assert_eq!(
            fixes("we were arriving in the station"),
            ["we were arriving at the station"]
        );
    }

    #[test]
    fn a_place_you_are_inside_stays_in() {
        allows("in the city");
        allows("in the car");
        allows("in the house");
        allows("arrived in brazil");
        allows("arrived in london");
        allows("at the party");
        allows("at the airport");
        allows("i work in the office");
        allows("the keys are in the door");
    }
}
