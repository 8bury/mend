use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Span, Token, TokenStringExt};

pub struct HaveYears;

const PRONOUNS: &[&str] = &["i", "you", "he", "she", "it", "we", "they"];
const AUXILIARIES: &[&str] = &["have", "has", "had"];
const BOUNDARIES: &[&str] = &["and", "but", "old", "so", "today", "now"];
const QUESTION_AUXILIARIES: &[&str] = &[
    "can", "could", "will", "would", "should", "might", "may", "must", "shall", "am", "is", "are",
    "was", "were", "don't", "doesn't", "didn't", "won't", "can't", "couldn't", "wouldn't",
];
const NUMBER_WORDS: &[&str] = &[
    "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven",
    "twelve",
];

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

const DURATION_WORDS: &[&str] = &[
    "of",
    "to",
    "in",
    "at",
    "on",
    "with",
    "for",
    "as",
    "until",
    "till",
    "since",
    "before",
    "after",
    "under",
    "over",
    "behind",
    "ahead",
    "left",
    "remaining",
    "more",
    "experience",
    "ago",
    "together",
    "worth",
    "total",
    "straight",
    "running",
    "runway",
    "history",
    "tenure",
    "service",
    "warranty",
    "support",
    "coverage",
    "data",
    "that",
    "seniority",
];

fn starts_a_number(tokens: &[Token], source: &[char], index: usize) -> bool {
    token_after(tokens, index).is_some_and(|next| {
        tokens[next].kind.is_number()
            || (tokens[next].kind.is_word()
                && NUMBER_WORDS.contains(&text(&tokens[next], source).as_str()))
    })
}

fn clause_end(tokens: &[Token], source: &[char], index: usize) -> Option<usize> {
    let Some(next) = token_after(tokens, index) else {
        return Some(index);
    };
    let kind = &tokens[next].kind;
    if !kind.is_word() {
        if kind.is_number()
            || kind.is_apostrophe()
            || kind.is_open_single()
            || kind.is_single_prime()
        {
            return None;
        }
        if kind.is_comma() {
            return if starts_a_number(tokens, source, next) {
                None
            } else {
                Some(index)
            };
        }
        return Some(index);
    }
    let word = text(&tokens[next], source);
    if word == "old" {
        return Some(next);
    }
    if casual_trailer(&word) {
        return Some(index);
    }
    if BOUNDARIES.contains(&word.as_str()) {
        let number_follows =
            token_after(tokens, next).is_some_and(|after| tokens[after].kind.is_number());
        return if number_follows { None } else { Some(index) };
    }
    let duration = DURATION_WORDS.contains(&word.as_str())
        || kind.is_preposition()
        || kind.is_verb_progressive_form();
    if duration { None } else { Some(index) }
}

fn casual_trailer(word: &str) -> bool {
    if crate::ABBREVIATIONS_SET.contains(word) {
        return true;
    }
    let laughter = |unit: &str| {
        word.len() >= unit.len() * 2
            && word.len().is_multiple_of(unit.len())
            && word
                .as_bytes()
                .chunks(unit.len())
                .all(|c| c == unit.as_bytes())
    };
    (word.len() >= 3 && word.chars().all(|c| c == 'k'))
        || laughter("ha")
        || laughter("he")
        || laughter("hi")
        || laughter("rs")
        || word == "xd"
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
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
                let mut start = sentence[index].span.start;
                let mut inverted = None;
                if let Some(before) = previous_word(sentence, index) {
                    let asking = text(&sentence[before], source);
                    if asking == "do" || asking == "does" || asking == "did" {
                        start = sentence[before].span.start;
                        inverted = Some((before, asking == "did"));
                    } else if QUESTION_AUXILIARIES.contains(&asking.as_str()) {
                        continue;
                    }
                }
                let number = sentence[number_index].get_str(source);
                let pronoun_text = sentence[index].get_str(source);
                let replacement = match inverted {
                    Some((before, past)) => {
                        let copula = to_be(&pronoun, if past { "had" } else { "has" });
                        let copula = if sentence[before]
                            .get_ch(source)
                            .first()
                            .is_some_and(|c| c.is_uppercase())
                        {
                            capitalize(copula)
                        } else {
                            copula.to_owned()
                        };
                        format!("{copula} {pronoun_text} {number} years old")
                    }
                    None => format!(
                        "{} {} {} years old",
                        pronoun_text,
                        to_be(&pronoun, &auxiliary),
                        number
                    ),
                };
                lints.push(Lint {
                    span: Span::new(start, sentence[end].span.end),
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
        assert_eq!(
            support::lint_count(&mut HaveYears, text),
            0,
            "HaveYears fired on {text:?}"
        );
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
    fn a_casual_trailer_ends_the_clause() {
        assert_eq!(fixes("I have 25 years lol"), ["I am 25 years old lol"]);
        assert_eq!(fixes("I have 25 years LOL"), ["I am 25 years old LOL"]);
        assert_eq!(fixes("I have 25 years old LOL"), ["I am 25 years old LOL"]);
        assert_eq!(fixes("i have 25 years kkkk"), ["i am 25 years old kkkk"]);
        assert_eq!(
            fixes("I have 25 years hahaha"),
            ["I am 25 years old hahaha"]
        );
        assert_eq!(fixes("I have 25 years rsrs"), ["I am 25 years old rsrs"]);
        assert_eq!(fixes("I have 25 years tbh"), ["I am 25 years old tbh"]);
    }

    #[test]
    fn fires_by_default_after_years() {
        assert_eq!(fixes("I have 25 years bro"), ["I am 25 years old bro"]);
        assert_eq!(fixes("I have 25 years!"), ["I am 25 years old!"]);
        assert_eq!(fixes("I have 25 years 🎉"), ["I am 25 years old 🎉"]);
        assert_eq!(
            fixes("I have 25 years and I love Rust."),
            ["I am 25 years old and I love Rust."]
        );
        assert_eq!(fixes("She has 30 years now."), ["She is 30 years old now."]);
    }

    #[test]
    fn stays_quiet_when_the_years_are_a_duration() {
        allows("I have 10 years working with Rust.");
        allows("We have 2 years in Lisbon.");
        allows("I have 3 years at Google.");
        allows("They have 20 years together.");
        allows("I have 4 years as a backend engineer.");
        allows("I have 6 years until retirement.");
        allows("We have 5 years ahead of us.");
        allows("I have 8 years coding professionally.");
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

    #[test]
    fn leaves_durations_with_punctuation_and_that_alone() {
        allows("I have 3 years' experience with Rust.");
        allows("I have 3 years' worth of data.");
        allows("I have 2 years, 3 months of experience.");
        allows("I have 2 years, three months of experience.");
        allows("She has 5 years seniority.");
        allows("We have 3 years that we can invest in this.");
        allows("It has 3 years that I work here.");
    }

    #[test]
    fn ordinary_casual_sentences_stay_alone() {
        allows("I am 25 years old.");
        allows("I'm 25.");
        allows("I have five years of experience.");
        allows("I have 5 years of experience.");
        allows("We have 3 years left.");
        allows("It has 4 years of history.");
        allows("I have 2 years' worth of data.");
        allows("I had 3 years at Google.");
        allows("She has 30 years with the company.");
        allows("He has 20 years experience.");
        allows("We have 3 years to go.");
        allows("I have 25 years under my belt.");
        allows("They have 20 years together.");
        assert_eq!(fixes("I have 25 years."), ["I am 25 years old."]);
        assert_eq!(fixes("Do you have 25 years?"), ["Are you 25 years old?"]);
    }

    #[test]
    fn turns_a_have_question_into_a_be_question() {
        assert_eq!(fixes("Do you have 25 years?"), ["Are you 25 years old?"]);
        assert_eq!(fixes("Does she have 30 years?"), ["Is she 30 years old?"]);
        assert_eq!(fixes("Did you have 25 years?"), ["Were you 25 years old?"]);
        assert_eq!(fixes("do I have 25 years?"), ["am I 25 years old?"]);
        allows("Can you have 25 years?");
    }
}
