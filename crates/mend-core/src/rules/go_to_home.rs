use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Span, Token, TokenStringExt};

pub struct GoToHome;

const VERBS: &[&str] = &[
    "go",
    "goes",
    "went",
    "going",
    "gone",
    "come",
    "comes",
    "came",
    "coming",
    "get",
    "gets",
    "got",
    "getting",
    "arrive",
    "arrives",
    "arrived",
    "arriving",
    "return",
    "returns",
    "returned",
    "returning",
];
const PREPOSITIONS: &[&str] = &["to", "in"];
const HOME_NOUNS: &[&str] = &[
    "page",
    "pages",
    "screen",
    "screens",
    "folder",
    "folders",
    "directory",
    "directory",
    "dir",
    "dashboard",
    "menu",
    "tab",
    "link",
    "button",
    "router",
    "wifi",
    "network",
    "server",
    "laptop",
    "machine",
    "office",
    "device",
    "app",
    "assistant",
    "brew",
    "lab",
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

fn is_capitalized(word: &str) -> bool {
    word.chars().next().is_some_and(char::is_uppercase)
}

impl Linter for GoToHome {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 1..sentence.len() {
                if !sentence[index].kind.is_word() {
                    continue;
                }
                if !PREPOSITIONS.contains(&text(&sentence[index], source).as_str()) {
                    continue;
                }
                if !sentence[index - 1].kind.is_whitespace() {
                    continue;
                }
                let Some(verb) = next_word_backwards(sentence, index) else {
                    continue;
                };
                if !VERBS.contains(&text(&sentence[verb], source).as_str()) {
                    continue;
                }
                let Some(home) = next_token(sentence, index) else {
                    continue;
                };
                let home_word = sentence[home].get_str(source);
                if !home_word.eq_ignore_ascii_case("home") || is_capitalized(&home_word) {
                    continue;
                }
                if let Some(following) = next_word(sentence, home)
                    && HOME_NOUNS.contains(&text(&sentence[following], source).as_str())
                {
                    continue;
                }
                lints.push(Lint {
                    span: Span::new(sentence[index - 1].span.start, sentence[index].span.end),
                    lint_kind: LintKind::Usage,
                    suggestions: vec![Suggestion::ReplaceWith(Vec::new())],
                    message: "`home` takes no preposition: `go home`, `arrive home`.".to_owned(),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags `go to home` and `arrive in home`, where English drops the preposition."
    }
}

fn next_word_backwards(tokens: &[Token], index: usize) -> Option<usize> {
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

#[cfg(test)]
mod tests {
    use super::GoToHome;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut GoToHome, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut GoToHome, text),
            0,
            "GoToHome fired on {text:?}"
        );
    }

    #[test]
    fn drops_the_preposition_before_home() {
        assert_eq!(fixes("I want to go to home."), ["I want to go home."]);
        assert_eq!(fixes("We arrived in home late."), ["We arrived home late."]);
        assert_eq!(
            fixes("She is coming to home now."),
            ["She is coming home now."]
        );
        assert_eq!(fixes("Get in home and sleep."), ["Get home and sleep."]);
        assert_eq!(
            fixes("They got to home at noon."),
            ["They got home at noon."]
        );
    }

    #[test]
    fn leaves_home_pages_and_names_alone() {
        allows("Go to the home page.");
        allows("Open the Home screen.");
        allows("Navigate to Home.");
        allows("I am going home.");
        allows("He arrived home late.");
        allows("We went to the office.");
        allows("Set the path to home directory.");
        allows("The script returns to the home directory.");
    }
}
