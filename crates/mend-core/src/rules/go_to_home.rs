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
    "walk",
    "walks",
    "walked",
    "walking",
    "drive",
    "drives",
    "drove",
    "driving",
    "head",
    "heads",
    "headed",
    "heading",
    "take",
    "takes",
    "took",
    "taking",
    "bring",
    "brings",
    "brought",
    "bringing",
    "move",
    "moves",
    "moved",
    "moving",
    "travel",
    "travels",
    "travelled",
    "traveled",
    "travelling",
    "traveling",
    "fly",
    "flies",
    "flew",
    "flying",
    "run",
    "runs",
    "ran",
    "running",
    "cycle",
    "cycles",
    "cycled",
    "cycling",
    "send",
    "sends",
    "sent",
    "sending",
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
    "directories",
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
    "game",
    "games",
    "team",
    "teams",
    "plate",
    "base",
    "town",
    "row",
    "key",
    "keys",
    "loan",
    "seller",
    "kit",
    "court",
    "ground",
    "grounds",
    "stadium",
    "match",
    "matches",
    "address",
    "addresses",
    "visit",
    "care",
];
const CONTINUATIONS: &[&str] = &["in", "on", "into"];
const OBJECTS: &[&str] = &["me", "us", "him", "her", "them", "it"];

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
                let mut leader = verb;
                if text(&sentence[leader], source) == "back" {
                    let Some(before) = next_word_backwards(sentence, leader) else {
                        continue;
                    };
                    leader = before;
                }
                if !VERBS.contains(&text(&sentence[leader], source).as_str())
                    && !an_object_after_a_verb(sentence, source, leader)
                {
                    continue;
                }
                let Some(home) = next_token(sentence, index) else {
                    continue;
                };
                let home_word = sentence[home].get_str(source);
                if !home_word.eq_ignore_ascii_case("home") || is_capitalized(&home_word) {
                    continue;
                }
                if starts_a_compound(sentence, source, home) {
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

fn starts_a_compound(tokens: &[Token], source: &[char], home: usize) -> bool {
    let Some(after) = next_word(tokens, home) else {
        return false;
    };
    let word = text(&tokens[after], source);
    if HOME_NOUNS.contains(&word.as_str()) || CONTINUATIONS.contains(&word.as_str()) {
        return true;
    }
    let kind = &tokens[after].kind;
    kind.is_noun()
        && !kind.is_verb()
        && !kind.is_adverb()
        && !kind.is_adjective()
        && !kind.is_preposition()
        && !kind.is_conjunction()
        && !kind.is_determiner()
        && !kind.is_pronoun()
        && !kind.is_number()
}

fn an_object_after_a_verb(tokens: &[Token], source: &[char], object: usize) -> bool {
    if !OBJECTS.contains(&text(&tokens[object], source).as_str()) {
        return false;
    }
    next_word_backwards(tokens, object)
        .is_some_and(|verb| VERBS.contains(&text(&tokens[verb], source).as_str()))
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

    #[test]
    fn leaves_home_compounds_alone() {
        allows("I go to home games every week.");
        allows("She went to home plate.");
        allows("The bus returns to home base at six.");
        allows("We arrived in home office mode.");
        allows("He drove to home town on sunday.");
        allows("The plan is very close to home for me.");
        allows("We want to home in on the bug.");
    }

    #[test]
    fn drops_the_preposition_after_back() {
        assert_eq!(fixes("We went back to home."), ["We went back home."]);
        assert_eq!(fixes("Let's go back to home."), ["Let's go back home."]);
        assert_eq!(fixes("Take me back to home."), ["Take me back home."]);
        allows("The road back to home is long.");
        allows("We got back to home base at six.");
    }

    #[test]
    fn ordinary_casual_sentences_stay_alone() {
        allows("I got home late.");
        allows("We walked home.");
        allows("The home page is down.");
        allows("Navigate to Home.");
        allows("The plan is very close to home.");
        allows("The path to the home directory.");
        allows("I am heading home.");
        allows("She sent it to her home address.");
        allows("There is no place like home.");
        allows("Take me home.");
        allows("Let us go home.");
        allows("Welcome home.");
        assert_eq!(fixes("I need to go to home."), ["I need to go home."]);
    }

    #[test]
    fn drops_the_preposition_after_common_verbs() {
        assert_eq!(
            fixes("I walk to home every day."),
            ["I walk home every day."]
        );
        assert_eq!(
            fixes("I drive to home after work."),
            ["I drive home after work."]
        );
        assert_eq!(fixes("Take me to home."), ["Take me home."]);
        assert_eq!(fixes("Bring them in home."), ["Bring them home."]);
        assert_eq!(fixes("We head to home at six."), ["We head home at six."]);
    }
}
