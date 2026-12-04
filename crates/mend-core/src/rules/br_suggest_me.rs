use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Span, Token};

pub struct SuggestMe;

const VERBS: &[&str] = &["suggest", "suggests", "suggested", "suggesting"];
const OBJECTS: &[&str] = &["me", "us", "him", "her", "them"];
const DETERMINERS: &[&str] = &[
    "a", "an", "the", "this", "that", "these", "those", "some", "another", "one", "my", "your",
    "his", "her", "our", "their",
];

fn lower(token: &Token, source: &[char]) -> String {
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

fn noun_phrase_end(tokens: &[Token], det_idx: usize) -> Option<usize> {
    let first = next_word(tokens, det_idx)?;
    let mut end = first;
    if tokens[first].kind.is_adjective()
        && let Some(second) = next_word(tokens, first)
        && tokens[second].kind.is_noun()
    {
        end = second;
    }
    Some(end)
}

impl Linter for SuggestMe {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let tokens = document.get_tokens();
        let source = document.get_source();
        let mut lints = Vec::new();
        for index in 0..tokens.len() {
            if !tokens[index].kind.is_word()
                || !VERBS.contains(&lower(&tokens[index], source).as_str())
            {
                continue;
            }
            let Some(obj_idx) = next_word(tokens, index) else {
                continue;
            };
            if !OBJECTS.contains(&lower(&tokens[obj_idx], source).as_str()) {
                continue;
            }
            let Some(det_idx) = next_word(tokens, obj_idx) else {
                continue;
            };
            if !DETERMINERS.contains(&lower(&tokens[det_idx], source).as_str()) {
                continue;
            }
            let Some(end_idx) = noun_phrase_end(tokens, det_idx) else {
                continue;
            };
            let span = Span::new(tokens[index].span.start, tokens[end_idx].span.end);
            let verb = tokens[index].get_str(source);
            let obj = tokens[obj_idx].get_str(source);
            let phrase: String = source[tokens[det_idx].span.start..tokens[end_idx].span.end]
                .iter()
                .collect();
            let replacement = format!("{verb} {phrase} to {obj}");
            lints.push(Lint {
                span,
                lint_kind: LintKind::Grammar,
                suggestions: vec![Suggestion::ReplaceWith(replacement.chars().collect())],
                message: "`suggest` puts the person after `to`: `suggest a library to me`."
                    .to_string(),
                priority: 30,
            });
        }
        lints
    }

    fn description(&self) -> &str {
        "Rewrites `suggest me <something>` into `suggest <something> to me`."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::support::{fixes, lint_count};

    #[test]
    fn rewrites_suggest_me_a_thing() {
        let mut rule = SuggestMe;
        assert_eq!(
            fixes(&mut rule, "he suggested me a library"),
            vec!["he suggested a library to me"]
        );
        assert_eq!(
            fixes(&mut rule, "She suggested us a great book."),
            vec!["She suggested a great book to us."]
        );
    }

    #[test]
    fn leaves_valid_suggest_alone() {
        let mut rule = SuggestMe;
        assert_eq!(lint_count(&mut rule, "he suggested a library to me"), 0);
        assert_eq!(lint_count(&mut rule, "she suggested me for the job"), 0);
        assert_eq!(lint_count(&mut rule, "he suggested we wait"), 0);
    }
}
