use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Punctuation, Token, TokenKind, TokenStringExt};

pub struct DroppedSubject;

const FOLLOWERS: &[&str] = &[
    "not",
    "so",
    "too",
    "very",
    "really",
    "kinda",
    "pretty",
    "just",
    "already",
    "still",
    "always",
    "never",
    "only",
    "such",
    "gonna",
    "probably",
    "definitely",
    "actually",
    "honestly",
    "literally",
    "also",
    "even",
    "both",
    "quite",
    "totally",
    "absolutely",
    "much",
    "more",
    "less",
    "way",
];
const NEGATIONS: &[&str] = &["don't", "dont", "doesn't", "doesnt", "didn't", "didnt"];
const PRONOUNS: &[&str] = &["i", "you", "he", "she", "it", "we", "they"];
const REPORTING: &[&str] = &[
    "think", "believe", "guess", "suppose", "bet", "feel", "know", "hope", "heard", "said",
];
const DESCRIPTORS: &[&str] = &[
    "a",
    "an",
    "the",
    "not",
    "so",
    "too",
    "very",
    "really",
    "kinda",
    "pretty",
    "that",
    "good",
    "great",
    "bad",
    "fine",
    "better",
    "worse",
    "hard",
    "easy",
    "true",
    "false",
    "worth",
    "possible",
    "impossible",
    "funny",
    "crazy",
    "weird",
    "nice",
    "cool",
    "fair",
    "clear",
    "obvious",
    "safe",
    "late",
    "early",
];
const NOUN_CLAUSES: &[&str] = &[
    "what",
    "all",
    "everything",
    "anything",
    "something",
    "thing",
    "things",
    "one",
    "part",
    "reason",
];
const RELATIVE_PRONOUNS: &[&str] = &["which", "who", "whom", "whose", "where"];
const TRAILERS: &[&str] = &[
    "lol",
    "tbh",
    "ngl",
    "imo",
    "imho",
    "idk",
    "fr",
    "bro",
    "bruh",
    "pls",
    "plz",
    "tho",
    "though",
    "anyway",
    "anyways",
    "seriously",
    "honestly",
    "ok",
    "okay",
];

#[derive(Clone, Copy, PartialEq)]
enum ClauseStart {
    No,
    Plain,
    AfterComma,
}

fn text(token: &Token, source: &[char]) -> String {
    token
        .get_str(source)
        .to_lowercase()
        .replace('\u{2019}', "'")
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

fn laughter(word: &str) -> bool {
    if word.len() < 3 {
        return false;
    }
    if word.chars().all(|c| c == 'k') {
        return true;
    }
    ["ha", "he", "hi", "rs"].iter().any(|unit| {
        word.len() >= unit.len() * 2
            && word.len().is_multiple_of(unit.len())
            && word
                .as_bytes()
                .chunks(unit.len())
                .all(|chunk| chunk == unit.as_bytes())
    })
}

fn trailer(word: &str) -> bool {
    TRAILERS.contains(&word) || word == "xd" || laughter(word)
}

fn clause_before_comma(tokens: &[Token], punct: usize) -> bool {
    let mut first = None;
    let mut cursor = punct;
    while cursor > 0 {
        cursor -= 1;
        let token = &tokens[cursor];
        if token.kind.is_whitespace() {
            continue;
        }
        if token.kind.is_sentence_terminator() || !token.kind.is_word() {
            break;
        }
        first = Some(cursor);
    }
    first.is_some_and(|index| tokens[index].kind.is_verb())
}

fn starts_clause(tokens: &[Token], source: &[char], index: usize) -> ClauseStart {
    let mut cursor = index;
    while cursor > 0 {
        cursor -= 1;
        let token = &tokens[cursor];
        if token.kind.is_whitespace() {
            continue;
        }
        if token.kind.is_sentence_terminator() {
            return ClauseStart::Plain;
        }
        if !token.kind.is_word() {
            return if clause_before_comma(tokens, cursor) {
                ClauseStart::Plain
            } else {
                ClauseStart::No
            };
        }
        let word = text(token, source);
        if trailer(&word) {
            return ClauseStart::Plain;
        }
        if NEGATIONS.contains(&word.as_str()) {
            return ClauseStart::AfterComma;
        }
        return ClauseStart::No;
    }
    ClauseStart::Plain
}

fn asks_a_question(tokens: &[Token]) -> bool {
    tokens
        .iter()
        .any(|token| matches!(token.kind, TokenKind::Punctuation(Punctuation::Question)))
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

fn relative_clause(tokens: &[Token], source: &[char], index: usize) -> bool {
    tokens[..index].iter().any(|token| {
        token.kind.is_word() && RELATIVE_PRONOUNS.contains(&text(token, source).as_str())
    })
}

fn pronoun_opens_clause(tokens: &[Token], source: &[char], pronoun: usize) -> bool {
    let Some(previous) = previous_word(tokens, pronoun) else {
        return true;
    };
    let word = text(&tokens[previous], source);
    if NOUN_CLAUSES.contains(&word.as_str()) || RELATIVE_PRONOUNS.contains(&word.as_str()) {
        return false;
    }
    let kind = &tokens[previous].kind;
    !kind.is_determiner() && !(kind.is_noun() && !kind.is_pronoun())
}

fn reports_an_opinion(tokens: &[Token], source: &[char], is: usize) -> bool {
    let Some(verb) = previous_word(tokens, is) else {
        return false;
    };
    if !REPORTING.contains(&text(&tokens[verb], source).as_str()) {
        return false;
    }
    let Some(pronoun) = previous_word(tokens, verb) else {
        return false;
    };
    if !PRONOUNS.contains(&text(&tokens[pronoun], source).as_str()) {
        return false;
    }
    pronoun_opens_clause(tokens, source, pronoun)
}

fn all_caps(original: &str) -> bool {
    let mut seen = false;
    for letter in original.chars().filter(|c| c.is_alphabetic()) {
        seen = true;
        if letter.is_lowercase() {
            return false;
        }
    }
    seen
}

fn keeps_case(original: &str, replacement: &str) -> String {
    if all_caps(original) {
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

impl Linter for DroppedSubject {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            if asks_a_question(sentence) {
                continue;
            }
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() || text(&sentence[index], source) != "is" {
                    continue;
                }
                if relative_clause(sentence, source, index) {
                    continue;
                }
                let Some(follower) = next_word(sentence, index) else {
                    continue;
                };
                let follower_word = text(&sentence[follower], source);
                let start = starts_clause(sentence, source, index);
                let reports =
                    start == ClauseStart::No && reports_an_opinion(sentence, source, index);
                if start == ClauseStart::No && !reports {
                    continue;
                }
                let allowed = if start == ClauseStart::No {
                    DESCRIPTORS.contains(&follower_word.as_str())
                } else {
                    FOLLOWERS.contains(&follower_word.as_str())
                };
                if !allowed {
                    continue;
                }
                let word = sentence[index].get_str(source);
                let mut span = sentence[index].span;
                let replacement = if start == ClauseStart::AfterComma {
                    if span.start > 0 && source[span.start - 1].is_whitespace() {
                        span.start -= 1;
                    }
                    ", it's"
                } else {
                    "it's"
                };
                lints.push(Lint {
                    span,
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::ReplaceWith(
                        keeps_case(&word, replacement).chars().collect(),
                    )],
                    message: "English keeps the subject: `it's not`, `i think it's a good idea`."
                        .to_owned(),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags a clause that starts with `is` and no subject: `it's not that hard`, `i think it's a good idea`."
    }
}
#[cfg(test)]
mod tests {
    use super::DroppedSubject;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut DroppedSubject, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut DroppedSubject, text),
            0,
            "DroppedSubject fired on {text:?}"
        );
    }

    #[test]
    fn adds_the_subject_at_the_start_of_a_clause() {
        assert_eq!(
            fixes("or just finish the passes in 1 month lol is not that hard tbh"),
            ["or just finish the passes in 1 month lol it's not that hard tbh"]
        );
        assert_eq!(
            fixes("lol if u dont want to listen just dont is not that hard"),
            ["lol if u dont want to listen just dont, it's not that hard"]
        );
        assert_eq!(fixes("is so good"), ["it's so good"]);
        assert_eq!(fixes("Is not that hard."), ["It's not that hard."]);
        assert_eq!(fixes("is very simple"), ["it's very simple"]);
        assert_eq!(fixes("is really late"), ["it's really late"]);
        assert_eq!(fixes("is kinda hard"), ["it's kinda hard"]);
        assert_eq!(fixes("is too much"), ["it's too much"]);
        assert_eq!(fixes("is pretty good"), ["it's pretty good"]);
        assert_eq!(fixes("tbh is not worth it"), ["tbh it's not worth it"]);
        assert_eq!(
            fixes("is not that hard, is so simple"),
            [
                "it's not that hard, is so simple",
                "is not that hard, it's so simple",
            ]
        );
    }

    #[test]
    fn a_negation_takes_a_comma() {
        assert_eq!(
            fixes("just dont is not that hard"),
            ["just dont, it's not that hard"]
        );
        assert_eq!(fixes("it didnt is not ready"), ["it didnt, it's not ready"]);
    }

    #[test]
    fn a_comma_set_off_parenthetical_keeps_the_subject() {
        allows("The API, in my opinion, is too slow.");
        allows("The meeting, however, is really important.");
        allows("The deadline, however, is very tight.");
        allows("The build, however, is not ready.");
        allows("This build, tbh, is pretty slow.");
        allows("The delay, though, is really annoying.");
        allows("The deploy, as we discussed, is really slow.");
        allows("The project (however) is very late.");
        allows("My laptop, seriously, is really slow.");
    }

    #[test]
    fn a_relative_clause_keeps_the_subject() {
        allows("The roadmap, which they believe is really important, ships next week.");
        allows("The bug, which i think is really bad, is fixed.");
        allows("The person who i think is really nice wrote it.");
        allows("The tool whose name i forgot is very good.");
        allows("The thing i think is a good idea");
    }

    #[test]
    fn keeps_the_shouted_case() {
        assert_eq!(fixes("IS SO GOOD"), ["IT'S SO GOOD"]);
        assert_eq!(fixes("KKKK IS NOT TRUE"), ["KKKK IT'S NOT TRUE"]);
    }

    #[test]
    fn a_casual_laugh_starts_a_clause() {
        assert_eq!(fixes("kkkk is so funny"), ["kkkk it's so funny"]);
        assert_eq!(fixes("hahaha is not true"), ["hahaha it's not true"]);
        assert_eq!(fixes("rsrs is so good"), ["rsrs it's so good"]);
        assert_eq!(fixes("xd is really bad"), ["xd it's really bad"]);
    }

    #[test]
    fn leaves_a_real_subject_alone() {
        allows("it is not that hard");
        allows("this is so good");
        allows("the problem is not that");
        allows("what is so");
        allows("why is not");
        allows("who is so");
        allows("she is too tired");
        allows("the build is very slow");
    }

    #[test]
    fn leaves_a_question_alone() {
        allows("Is it good?");
        allows("Is this ok");
        allows("is that so?");
        allows("Is not that hard?");
    }

    #[test]
    fn an_opinion_keeps_its_subject() {
        assert_eq!(
            fixes("i think is a good idea"),
            ["i think it's a good idea"]
        );
        assert_eq!(fixes("i guess is fine"), ["i guess it's fine"]);
        assert_eq!(fixes("i believe is not true"), ["i believe it's not true"]);
        assert_eq!(
            fixes("i think is really hard"),
            ["i think it's really hard"]
        );
        assert_eq!(fixes("i know is possible"), ["i know it's possible"]);
        assert_eq!(
            fixes("tbh i think is a good idea"),
            ["tbh i think it's a good idea"]
        );
    }

    #[test]
    fn a_noun_clause_subject_stays_alone() {
        allows("what i think is a good idea");
        allows("all i know is true");
        allows("everything i heard is so weird");
        allows("the thing i think is a good idea");
        allows("the book i think is good");
    }
}
