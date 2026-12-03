use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Punctuation, Token, TokenKind, TokenStringExt};

pub struct YesterdayIGo;

const PRONOUNS: &[&str] = &["i", "you", "he", "she", "we", "they", "it"];
const LAST_PARTS: &[&str] = &[
    "night",
    "week",
    "month",
    "year",
    "weekend",
    "summer",
    "sprint",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
const ADVERBS: &[&str] = &["also", "still", "then", "just"];
const VERBS: &[(&str, &str)] = &[
    ("go", "went"),
    ("do", "did"),
    ("see", "saw"),
    ("make", "made"),
    ("have", "had"),
    ("get", "got"),
    ("eat", "ate"),
    ("buy", "bought"),
    ("come", "came"),
    ("take", "took"),
    ("meet", "met"),
    ("learn", "learned"),
    ("work", "worked"),
    ("watch", "watched"),
    ("play", "played"),
    ("talk", "talked"),
    ("start", "started"),
    ("finish", "finished"),
    ("find", "found"),
    ("think", "thought"),
];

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

fn starts_clause(tokens: &[Token], index: usize) -> bool {
    let mut cursor = index;
    while cursor > 0 {
        cursor -= 1;
        let kind = &tokens[cursor].kind;
        if matches!(kind, TokenKind::Newline(_)) {
            return true;
        }
        if kind.is_whitespace() {
            continue;
        }
        if kind.is_sentence_terminator() {
            return true;
        }
        return matches!(
            kind,
            TokenKind::Punctuation(Punctuation::Comma)
                | TokenKind::Punctuation(Punctuation::Semicolon)
                | TokenKind::Punctuation(Punctuation::Colon)
        );
    }
    true
}

fn marker_end(tokens: &[Token], source: &[char], index: usize) -> Option<usize> {
    let word = text(&tokens[index], source);
    if word == "yesterday" {
        return Some(index);
    }
    if word != "last" {
        return None;
    }
    let part = next_word(tokens, index)?;
    if LAST_PARTS.contains(&text(&tokens[part], source).as_str()) {
        Some(part)
    } else {
        None
    }
}

impl Linter for YesterdayIGo {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() || !starts_clause(sentence, index) {
                    continue;
                }
                let Some(marker) = marker_end(sentence, source, index) else {
                    continue;
                };
                let mut cursor = marker;
                if let Some(comma) = next_token(sentence, cursor)
                    && matches!(
                        sentence[comma].kind,
                        TokenKind::Punctuation(Punctuation::Comma)
                    )
                {
                    cursor = comma;
                }
                let Some(pronoun) = next_word(sentence, cursor) else {
                    continue;
                };
                if !PRONOUNS.contains(&text(&sentence[pronoun], source).as_str()) {
                    continue;
                }
                let mut current = pronoun;
                if let Some(adverb) = next_word(sentence, current)
                    && ADVERBS.contains(&text(&sentence[adverb], source).as_str())
                {
                    current = adverb;
                }
                let Some(verb) = next_word(sentence, current) else {
                    continue;
                };
                let word = text(&sentence[verb], source);
                let Some((_, past)) = VERBS.iter().find(|(present, _)| *present == word) else {
                    continue;
                };
                lints.push(Lint {
                    span: sentence[verb].span,
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::ReplaceWith(past.chars().collect())],
                    message:
                        "A finished time like `yesterday` takes the past tense: `yesterday I went`."
                            .to_owned(),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags a present-tense verb after `yesterday` or `last week`, where English wants the past tense."
    }
}

#[cfg(test)]
mod tests {
    use super::YesterdayIGo;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut YesterdayIGo, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut YesterdayIGo, text),
            0,
            "YesterdayIGo fired on {text:?}"
        );
    }

    #[test]
    fn turns_present_tense_into_past_after_a_finished_time() {
        assert_eq!(
            fixes("Yesterday I go to the conference."),
            ["Yesterday I went to the conference."]
        );
        assert_eq!(
            fixes("Last week I see the bug."),
            ["Last week I saw the bug."]
        );
        assert_eq!(
            fixes("Last night I eat pizza."),
            ["Last night I ate pizza."]
        );
        assert_eq!(
            fixes("Yesterday, we take the train."),
            ["Yesterday, we took the train."]
        );
        assert_eq!(
            fixes("Last month she make a cake."),
            ["Last month she made a cake."]
        );
    }

    #[test]
    fn leaves_past_tense_and_other_subjects_alone() {
        allows("Yesterday I went to the conference.");
        allows("Yesterday the students go home.");
        allows("Last week the team see the bug.");
        allows("Yesterday I am tired.");
        allows("Today I go to the office.");
        allows("Last year I worked at Google.");
        allows("The last week of the sprint is busy.");
    }

    #[test]
    fn reads_each_line_of_a_pasted_fragment_on_its_own() {
        assert_eq!(
            fixes("I asked something\nYesterday I go to the meetup."),
            ["I asked something\nYesterday I went to the meetup."]
        );
        assert_eq!(
            fixes("the notes are here\nLast week I see the bug."),
            ["the notes are here\nLast week I saw the bug."]
        );
    }

    #[test]
    fn a_weekday_after_last_marks_a_finished_time_too() {
        assert_eq!(
            fixes("Last friday I go to the gym."),
            ["Last friday I went to the gym."]
        );
        assert_eq!(
            fixes("Last Friday I see the bug."),
            ["Last Friday I saw the bug."]
        );
        allows("Last friday I went to the gym.");
        allows("The last friday of the month is busy.");
        allows("I will go on the last friday of the month.");
    }

    #[test]
    fn ordinary_casual_sentences_stay_alone() {
        allows("Yesterday I went to the gym.");
        allows("Last week I saw the bug.");
        allows("Yesterday it rained all day.");
        allows("Last week the team shipped it.");
        allows("Yesterday, my friend and I went out.");
        allows("The last week was busy.");
        allows("Last night's game was great.");
        allows("Yesterday I am tired.");
        allows("Last year I worked at Google.");
        allows("Yesterday I was thinking in changing jobs.");
        assert_eq!(
            fixes("Yesterday I go to the gym."),
            ["Yesterday I went to the gym."]
        );
    }

    #[test]
    fn writes_the_past_tense_in_lowercase() {
        assert_eq!(
            fixes("Yesterday I Go to the store."),
            ["Yesterday I went to the store."]
        );
    }

    #[test]
    fn reads_the_verb_past_an_adverb_or_a_new_last_part() {
        assert_eq!(
            fixes("Yesterday I also go to the gym."),
            ["Yesterday I also went to the gym."]
        );
        assert_eq!(
            fixes("Last weekend I just watch movies."),
            ["Last weekend I just watched movies."]
        );
        assert_eq!(
            fixes("Last summer we take the train."),
            ["Last summer we took the train."]
        );
    }
}
