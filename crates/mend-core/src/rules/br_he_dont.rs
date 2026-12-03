use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Span, Token, TokenStringExt};

pub struct HeDont;

const SUBJECTS: &[&str] = &["he", "she", "it"];
const NEGATIONS: &[&str] = &["dont", "don't"];
const BLOCKERS: &[&str] = &[
    "do", "does", "did", "can", "could", "will", "would", "should", "shall", "may", "might",
    "must", "to", "let", "lets", "letting", "make", "makes", "made", "making", "help", "helps",
    "helped", "helping", "see", "sees", "saw", "watch", "watches", "watched", "hear", "hears",
    "heard",
];

fn text(token: &Token, source: &[char]) -> String {
    token
        .get_str(source)
        .to_lowercase()
        .replace('\u{2019}', "'")
}

fn in_cases_of(template: &[char], value: &str) -> String {
    match Suggestion::replace_with_match_case_str(value, template) {
        Suggestion::ReplaceWith(chars) => chars.into_iter().collect(),
        _ => value.to_owned(),
    }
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

fn blocked_before(tokens: &[Token], source: &[char], index: usize) -> bool {
    let Some(previous) = previous_word(tokens, index) else {
        return false;
    };
    if !tokens[previous].kind.is_word() {
        return false;
    }
    BLOCKERS.contains(&text(&tokens[previous], source).as_str())
}

fn subject_before(tokens: &[Token], source: &[char], negation: usize) -> Option<usize> {
    let mut cursor = negation;
    loop {
        let previous = previous_word(tokens, cursor)?;
        if SUBJECTS.contains(&text(&tokens[previous], source).as_str()) {
            return Some(previous);
        }
        if !tokens[previous].kind.is_adverb() {
            return None;
        }
        cursor = previous;
    }
}

impl Linter for HeDont {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() {
                    continue;
                }
                if !NEGATIONS.contains(&text(&sentence[index], source).as_str()) {
                    continue;
                }
                let Some(subject) = subject_before(sentence, source, index) else {
                    continue;
                };
                if blocked_before(sentence, source, subject) {
                    continue;
                }
                let subject_text = sentence[subject].get_str(source);
                let contraction = in_cases_of(sentence[index].get_ch(source), "doesn't");
                let kept: String = source[sentence[subject].span.start..sentence[index].span.start]
                    .iter()
                    .collect();
                lints.push(Lint {
                    span: Span::new(sentence[subject].span.start, sentence[index].span.end),
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::ReplaceWith(
                        format!("{kept}{contraction}").chars().collect(),
                    )],
                    message: format!("`{subject_text}` takes `doesn't`, not `don't`."),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags `he dont`, `she dont` and `it dont`: a third-person subject takes `doesn't`."
    }
}

#[cfg(test)]
mod tests {
    use super::HeDont;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut HeDont, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut HeDont, text),
            0,
            "HeDont fired on {text:?}"
        );
    }

    #[test]
    fn a_third_person_subject_takes_doesnt() {
        assert_eq!(fixes("he dont know"), ["he doesn't know"]);
        assert_eq!(fixes("it dont matter"), ["it doesn't matter"]);
        assert_eq!(fixes("she don't care"), ["she doesn't care"]);
        assert_eq!(fixes("It dont work"), ["It doesn't work"]);
        assert_eq!(fixes("he don't like it"), ["he doesn't like it"]);
    }

    #[test]
    fn other_subjects_keep_their_dont() {
        allows("we dont know");
        allows("they dont care");
        allows("i dont think so");
        allows("you dont need it");
        allows("he doesn't know");
        allows("it doesn't matter");
        allows("she doesn't care");
    }

    #[test]
    fn an_infinitive_or_a_causative_is_alone() {
        allows("let he dont");
        allows("to make it dont break");
        allows("does he dont");
    }

    #[test]
    fn an_adverb_between_the_subject_and_dont_is_fine() {
        assert_eq!(fixes("he really dont care"), ["he really doesn't care"]);
        assert_eq!(fixes("she just dont get it"), ["she just doesn't get it"]);
        assert_eq!(fixes("it still dont work"), ["it still doesn't work"]);
        assert_eq!(fixes("He Really Dont Care"), ["He Really Doesn't Care"]);
    }

    #[test]
    fn a_curly_apostrophe_counts_too() {
        assert_eq!(fixes("she don\u{2019}t know"), ["she doesn't know"]);
        assert_eq!(fixes("it don\u{2019}t matter"), ["it doesn't matter"]);
        assert_eq!(
            fixes("He dont know, and he don\u{2019}t care"),
            [
                "He doesn't know, and he don\u{2019}t care",
                "He dont know, and he doesn't care"
            ]
        );
    }

    #[test]
    fn an_uppercase_sentence_keeps_its_case() {
        assert_eq!(fixes("HE DONT CARE"), ["HE DOESN'T CARE"]);
        assert_eq!(fixes("SHE DON\u{2019}T KNOW"), ["SHE DOESN'T KNOW"]);
        assert_eq!(fixes("It dont work"), ["It doesn't work"]);
    }
}
