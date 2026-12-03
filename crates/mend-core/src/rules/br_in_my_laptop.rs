use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Token, TokenKind, TokenStringExt};

pub struct InMyLaptop;

const DEVICES: &[&str] = &[
    "laptop",
    "laptops",
    "computer",
    "computers",
    "pc",
    "pcs",
    "phone",
    "phones",
    "cellphone",
    "cellphones",
    "mobile",
    "tablet",
    "tablets",
    "screen",
    "screens",
    "monitor",
    "monitors",
    "desktop",
    "desktops",
];
const CONTAINERS: &[&str] = &[
    "bag", "case", "charger", "cover", "dock", "folder", "holder", "mount", "sleeve", "stand",
];
const POSSESSIVES: &[&str] = &["my", "your", "his", "her", "our", "their", "the"];
const ACTION_VERBS: &[&str] = &[
    "display",
    "show",
    "play",
    "watch",
    "see",
    "read",
    "install",
    "installs",
    "use",
    "run",
    "open",
    "save",
    "store",
    "download",
    "upload",
    "record",
    "write",
    "type",
    "edit",
    "put",
    "keep",
    "find",
    "view",
    "check",
    "test",
    "click",
    "tap",
    "load",
    "render",
    "stream",
    "deploy",
    "compile",
    "build",
    "saw",
    "seen",
    "watched",
    "played",
    "showed",
    "shown",
    "installed",
    "used",
    "opened",
    "saved",
    "stored",
    "downloaded",
    "uploaded",
    "recorded",
    "wrote",
    "typed",
    "edited",
    "kept",
    "found",
    "viewed",
    "checked",
    "tested",
    "loaded",
    "rendered",
    "streamed",
    "deployed",
    "compiled",
    "built",
    "put",
    "read",
    "runs",
    "displays",
    "shows",
    "plays",
    "watches",
    "sees",
    "reads",
    "installs",
    "uses",
    "opens",
    "saves",
    "keeps",
    "finds",
    "views",
    "checks",
    "loads",
    "renders",
    "streams",
    "builds",
    "compiles",
];
const LINKING: &[&str] = &[
    "is", "are", "was", "were", "be", "been", "being", "seems", "seem", "looks", "look", "feels",
    "feel", "get", "gets", "got", "has", "have", "had",
];
const OBJECTS: &[&str] = &[
    "it",
    "them",
    "him",
    "her",
    "me",
    "us",
    "this",
    "that",
    "these",
    "those",
    "everything",
    "something",
    "nothing",
    "anything",
];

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

fn previous_content_word(tokens: &[Token], index: usize) -> Option<usize> {
    let mut cursor = index;
    while cursor > 0 {
        cursor -= 1;
        if tokens[cursor].kind.is_word() {
            return Some(cursor);
        }
        if !tokens[cursor].kind.is_whitespace()
            && !matches!(tokens[cursor].kind, TokenKind::Punctuation(_))
        {
            return None;
        }
    }
    None
}

fn acts_on_a_device(token: &Token, source: &[char]) -> bool {
    let word = text(token, source);
    if LINKING.contains(&word.as_str()) {
        return false;
    }
    ACTION_VERBS.contains(&word.as_str())
        || (token.kind.is_verb() && !token.kind.is_auxiliary_verb() && !token.kind.is_noun())
}

fn driven_by_a_verb(tokens: &[Token], source: &[char], index: usize) -> bool {
    let Some(before) = previous_content_word(tokens, index) else {
        return false;
    };
    if acts_on_a_device(&tokens[before], source) {
        return true;
    }
    if !OBJECTS.contains(&text(&tokens[before], source).as_str()) {
        return false;
    }
    previous_word(tokens, before).is_some_and(|verb| acts_on_a_device(&tokens[verb], source))
}

fn starts_a_phrase(tokens: &[Token], index: usize) -> bool {
    index == 0
        || tokens[index - 1].kind.is_whitespace()
        || matches!(tokens[index - 1].kind, TokenKind::Punctuation(_))
}

fn names_a_container(tokens: &[Token], source: &[char], device: usize) -> bool {
    next_word(tokens, device).is_some_and(|next| {
        CONTAINERS.contains(&text(&tokens[next], source).as_str()) || tokens[next].kind.is_noun()
    })
}

impl Linter for InMyLaptop {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 1..sentence.len() {
                if !sentence[index].kind.is_word() || text(&sentence[index], source) != "in" {
                    continue;
                }
                if !starts_a_phrase(sentence, index) {
                    continue;
                }
                let Some(determiner) = next_word(sentence, index) else {
                    continue;
                };
                if !POSSESSIVES.contains(&text(&sentence[determiner], source).as_str()) {
                    continue;
                }
                let Some(device) = next_word(sentence, determiner) else {
                    continue;
                };
                if !DEVICES.contains(&text(&sentence[device], source).as_str()) {
                    continue;
                }
                if names_a_container(sentence, source, device) {
                    continue;
                }
                if !driven_by_a_verb(sentence, source, index) {
                    continue;
                }
                let original = sentence[index].get_ch(source);
                lints.push(Lint {
                    span: sentence[index].span,
                    lint_kind: LintKind::Usage,
                    suggestions: vec![Suggestion::replace_with_match_case_str("on", original)],
                    message: "Something is `on` a screen: `display it on my laptop`.".to_owned(),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Changes `in my laptop` to `on my laptop` after a verb that puts content on a screen."
    }
}

#[cfg(test)]
mod tests {
    use super::InMyLaptop;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut InMyLaptop, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut InMyLaptop, text),
            0,
            "InMyLaptop fired on {text:?}"
        );
    }

    #[test]
    fn screens_take_on() {
        assert_eq!(
            fixes("choose the best ones to display in my laptop"),
            ["choose the best ones to display on my laptop"]
        );
        assert_eq!(
            fixes("i installed it in my pc"),
            ["i installed it on my pc"]
        );
        assert_eq!(fixes("Play it in your phone."), ["Play it on your phone."]);
        assert_eq!(
            fixes("I saw it in the screen."),
            ["I saw it on the screen."]
        );
        assert_eq!(
            fixes("She runs it in her desktop."),
            ["She runs it on her desktop."]
        );
        assert_eq!(
            fixes("Save it in the computer."),
            ["Save it on the computer."]
        );
        assert_eq!(
            fixes("Open it in the monitor."),
            ["Open it on the monitor."]
        );
    }

    #[test]
    fn hardware_parts_stay_in() {
        allows("The battery in my laptop is dead.");
        allows("The fan in my pc is loud.");
        allows("Something is wrong in my laptop.");
        allows("There is a crack in the screen.");
        allows("The app is in my phone.");
        allows("Put the sticker in my notebook.");
    }

    #[test]
    fn containers_and_covers_take_in() {
        allows("I keep it in my phone case.");
        allows("I saved it in my notebook folder.");
        allows("I saved it in my desktop folder.");
        allows("I keep the cable in my laptop bag.");
        allows("I keep it in my laptop bag.");
        allows("I stored it in my phone stand.");
        allows("I wrote it in my notebook.");
        allows("I noted it in my notebook.");
        allows("I keep the notes in my phone case.");
    }

    #[test]
    fn a_phrase_after_punctuation_still_fires() {
        assert_eq!(
            fixes("I saved it (in my laptop)."),
            ["I saved it (on my laptop)."]
        );
        assert_eq!(
            fixes("I saved it, in my laptop."),
            ["I saved it, on my laptop."]
        );
    }
}
