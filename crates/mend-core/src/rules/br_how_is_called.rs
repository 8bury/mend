use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Span, Token};

pub struct HowIsCalled;

const BE_VERBS: &[&str] = &["is", "are", "was", "were"];
const DETERMINERS: &[&str] = &[
    "this", "that", "these", "those", "the", "a", "an", "my", "your", "his", "her", "our", "their",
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

fn subject_end(tokens: &[Token], det_idx: usize) -> Option<usize> {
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

impl Linter for HowIsCalled {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let tokens = document.get_tokens();
        let source = document.get_source();
        let mut lints = Vec::new();
        for index in 0..tokens.len() {
            if !tokens[index].kind.is_word() || lower(&tokens[index], source) != "how" {
                continue;
            }
            let Some(be_idx) = next_word(tokens, index) else {
                continue;
            };
            if !BE_VERBS.contains(&lower(&tokens[be_idx], source).as_str()) {
                continue;
            }
            let Some(called_idx) = next_word(tokens, be_idx) else {
                continue;
            };
            if lower(&tokens[called_idx], source) != "called" {
                continue;
            }
            let Some(det_idx) = next_word(tokens, called_idx) else {
                continue;
            };
            if !DETERMINERS.contains(&lower(&tokens[det_idx], source).as_str()) {
                continue;
            }
            let Some(end_idx) = subject_end(tokens, det_idx) else {
                continue;
            };
            let span = Span::new(tokens[index].span.start, tokens[end_idx].span.end);
            let how = tokens[index].get_str(source);
            let what = if how.chars().next().is_some_and(char::is_uppercase) {
                "What"
            } else {
                "what"
            };
            let be = tokens[be_idx].get_str(source);
            let subject: String = source[tokens[det_idx].span.start..tokens[end_idx].span.end]
                .iter()
                .collect();
            let replacement = format!("{what} {be} {subject} called");
            lints.push(Lint {
                span,
                lint_kind: LintKind::Grammar,
                suggestions: vec![Suggestion::ReplaceWith(replacement.chars().collect())],
                message:
                    "English asks `what is <something> called`, not `how is called <something>`."
                        .to_string(),
                priority: 30,
            });
        }
        lints
    }

    fn description(&self) -> &str {
        "Rewrites `how is called <something>` into `what is <something> called`."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::support::{fixes, lint_count};

    #[test]
    fn rewrites_how_is_called() {
        let mut rule = HowIsCalled;
        assert_eq!(
            fixes(&mut rule, "how is called this function"),
            vec!["what is this function called"]
        );
        assert_eq!(
            fixes(&mut rule, "How are called those new hooks?"),
            vec!["What are those new hooks called?"]
        );
    }

    #[test]
    fn leaves_valid_called_alone() {
        let mut rule = HowIsCalled;
        assert_eq!(lint_count(&mut rule, "what is this function called"), 0);
        assert_eq!(lint_count(&mut rule, "how is it called from rust?"), 0);
    }
}
