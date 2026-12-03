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
const TRIGGERS: &[&str] = &[
    "i", "you", "he", "she", "it", "we", "they", "to", "can", "could", "will", "would", "should",
    "shall", "may", "might", "must", "cannot", "can't", "won't", "am", "is", "are", "was", "were",
    "be", "been", "being", "do", "does", "did", "don't", "dont", "doesn't", "didn't", "let's",
    "lets",
];
const ADJUNCTS: &[&str] = &[
    "morning",
    "afternoon",
    "evening",
    "night",
    "nights",
    "week",
    "weeks",
    "weekend",
    "weekends",
    "month",
    "months",
    "year",
    "years",
    "hour",
    "hours",
    "day",
    "days",
    "minute",
    "minutes",
    "quarter",
    "quarters",
    "spring",
    "summer",
    "autumn",
    "fall",
    "winter",
    "future",
    "past",
    "beginning",
    "end",
    "middle",
    "moment",
    "dark",
    "light",
    "rain",
    "snow",
    "cold",
    "heat",
    "shade",
    "sun",
    "sunlight",
    "shadow",
    "fog",
    "office",
    "room",
    "house",
    "home",
    "background",
    "foreground",
    "distance",
    "corner",
    "side",
    "crowd",
    "water",
    "mirror",
];
const COPULAS: &[&str] = &[
    "is", "are", "was", "were", "seem", "seems", "sound", "sounds",
];

fn text(token: &Token, source: &[char]) -> String {
    token
        .get_str(source)
        .to_lowercase()
        .replace('\u{2019}', "'")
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

fn verb_context(tokens: &[Token], source: &[char], focus: usize) -> bool {
    let mut cursor = focus;
    loop {
        let Some(before) = previous_word(tokens, cursor) else {
            return true;
        };
        let token = &tokens[before];
        if token.kind.is_adverb() && !token.kind.is_adjective() {
            cursor = before;
            continue;
        }
        return TRIGGERS.contains(&text(token, source).as_str());
    }
}

fn topic_phrase(tokens: &[Token], source: &[char], head: usize) -> bool {
    let mut cursor = head;
    let mut nouns = 0;
    while let Some(index) = next_word(tokens, cursor) {
        let token = &tokens[index];
        if ADJUNCTS.contains(&text(token, source).as_str()) {
            return false;
        }
        if token.kind.is_preposition() || token.kind.is_conjunction() {
            break;
        }
        if token.kind.is_verb() && !token.kind.is_noun() && !token.kind.is_adjective() {
            break;
        }
        if token.kind.is_noun() {
            nouns += 1;
        }
        cursor = index;
    }
    if nouns == 0 {
        return false;
    }
    !next_word(tokens, cursor)
        .is_some_and(|index| COPULAS.contains(&text(&tokens[index], source).as_str()))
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
                if !verb_context(sentence, source, verb) {
                    continue;
                }
                let Some(head) = next_word(sentence, index) else {
                    continue;
                };
                let word = text(&sentence[head], source);
                if !HEADS.contains(&word.as_str()) || !topic_phrase(sentence, source, head) {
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
        "Changes `focus in` to `focus on` when a verb `focus` is followed by a topic."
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
    fn keeps_the_shouted_case() {
        assert_eq!(
            fixes("WE MUST FOCUS IN THE ROADMAP"),
            ["WE MUST FOCUS ON THE ROADMAP"]
        );
    }

    #[test]
    fn a_curly_apostrophe_counts_too() {
        assert_eq!(
            fixes("we don\u{2019}t focus in the roadmap"),
            ["we don\u{2019}t focus on the roadmap"]
        );
        assert_eq!(
            fixes("they didn\u{2019}t focus in the roadmap"),
            ["they didn\u{2019}t focus on the roadmap"]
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
        assert_eq!(
            fixes("We should really focus in this release."),
            ["We should really focus on this release."]
        );
        assert_eq!(
            fixes("Focus in the product roadmap."),
            ["Focus on the product roadmap."]
        );
    }

    #[test]
    fn the_noun_focus_keeps_in() {
        allows("Our main focus in this quarter is revenue.");
        allows("The company's focus in the market changed.");
        allows("Our strongest focus in this release is speed.");
        allows("The core focus in this release is speed.");
        allows("Everything is in focus in this shot.");
        allows("The subject stayed in focus in the middle of the frame.");
        allows("The focus in this book is clear.");
        allows("My focus in life is my family.");
        allows("A focus in the market is what we need.");
    }

    #[test]
    fn time_and_place_adjuncts_keep_in() {
        allows("I like to focus in the early morning.");
        allows("We usually focus in the first hour of the day.");
        allows("The camera cannot focus in the dark.");
        allows("The camera will not focus in this light, so use a tripod.");
        allows("I like to focus in the morning.");
    }

    #[test]
    fn leaves_the_phrasal_uses_alone() {
        allows("I will focus in on the details later.");
        allows("We should focus on the roadmap.");
        allows("Focus on what matters.");
        allows("I want to focus in depth on that.");
    }
}
