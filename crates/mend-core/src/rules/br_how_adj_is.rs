use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Span, Token, TokenKind, TokenStringExt};

pub struct HowAdjIs;

const REPORTING: &[&str] = &[
    "ask",
    "asks",
    "asked",
    "asking",
    "show",
    "shows",
    "showed",
    "shown",
    "showing",
    "know",
    "knows",
    "knew",
    "known",
    "knowing",
    "see",
    "sees",
    "saw",
    "seen",
    "realize",
    "realizes",
    "realized",
    "realizing",
    "understand",
    "understands",
    "understood",
    "understanding",
    "imagine",
    "imagines",
    "imagined",
    "explain",
    "explains",
    "explained",
    "explaining",
    "tell",
    "tells",
    "told",
    "telling",
    "say",
    "says",
    "said",
    "saying",
    "notice",
    "notices",
    "noticed",
    "noticing",
    "believe",
    "believes",
    "believed",
    "believing",
    "wonder",
    "wonders",
    "wondered",
    "wondering",
    "remember",
    "remembers",
    "remembered",
    "remembering",
    "forget",
    "forgets",
    "forgot",
    "forgotten",
    "forgetting",
    "learn",
    "learns",
    "learned",
    "learnt",
    "learning",
    "check",
    "checks",
    "checked",
    "checking",
];
const DETERMINERS: &[&str] = &[
    "our", "the", "my", "your", "this", "his", "her", "their", "its", "these", "those",
];
const SUBJECT_PRONOUNS: &[&str] = &["i", "you", "he", "she", "it", "we", "they", "this", "that"];
const VERSIONS: &[&str] = &["am", "is", "are", "was", "were"];
const OBJECT_PRONOUNS: &[&str] = &["me", "us", "him", "her", "them"];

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

fn describes_the_noun(token: &Token) -> bool {
    let kind = &token.kind;
    if kind.is_adjective() || kind.is_adverb() {
        return true;
    }
    if kind.is_noun() || kind.is_verb() || kind.is_preposition() || kind.is_determiner() {
        return false;
    }
    kind.is_word() && kind.is_oov()
}

fn ends_the_clause(tokens: &[Token], index: usize) -> bool {
    let mut cursor = index + 1;
    while cursor < tokens.len() {
        let kind = &tokens[cursor].kind;
        if matches!(kind, TokenKind::Newline(_)) {
            return true;
        }
        if kind.is_word() {
            return false;
        }
        if !kind.is_whitespace() {
            return true;
        }
        cursor += 1;
    }
    true
}

fn in_cases_of(template: &[char], value: &str) -> String {
    match Suggestion::replace_with_match_case_str(value, template) {
        Suggestion::ReplaceWith(chars) => chars.into_iter().collect(),
        _ => value.to_owned(),
    }
}

fn looks_plural(word: &str) -> bool {
    word.len() > 2
        && word.ends_with('s')
        && !word.ends_with("ss")
        && !word.ends_with("us")
        && !word.ends_with("is")
}

fn agreeing_verb(determiner: &str, verb: &str, noun: &str) -> Option<&'static str> {
    if matches!(determiner, "these" | "those") {
        if !looks_plural(noun) {
            return None;
        }
        return match verb {
            "is" | "am" | "are" => Some("are"),
            "was" | "were" => Some("were"),
            _ => None,
        };
    }
    if looks_plural(noun) {
        return match verb {
            "are" => Some("are"),
            "were" => Some("were"),
            _ => None,
        };
    }
    match verb {
        "is" => Some("is"),
        "was" => Some("was"),
        _ => None,
    }
}

fn reports(tokens: &[Token], source: &[char], how: usize) -> bool {
    let Some(previous) = previous_word(tokens, how) else {
        return false;
    };
    let word = text(&tokens[previous], source);
    if REPORTING.contains(&word.as_str()) {
        return true;
    }
    if !OBJECT_PRONOUNS.contains(&word.as_str()) {
        return false;
    }
    previous_word(tokens, previous)
        .is_some_and(|earlier| REPORTING.contains(&text(&tokens[earlier], source).as_str()))
}

impl Linter for HowAdjIs {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 1..sentence.len() {
                if !sentence[index].kind.is_word() || text(&sentence[index], source) != "how" {
                    continue;
                }
                if !reports(sentence, source, index) {
                    continue;
                }
                let Some(adjective) = next_word(sentence, index) else {
                    continue;
                };
                if !describes_the_noun(&sentence[adjective]) {
                    continue;
                }
                let Some(verb) = next_word(sentence, adjective) else {
                    continue;
                };
                let verb_word = text(&sentence[verb], source);
                if !VERSIONS.contains(&verb_word.as_str()) {
                    continue;
                }
                if let Some(subject) = next_word(sentence, verb)
                    && SUBJECT_PRONOUNS.contains(&text(&sentence[subject], source).as_str())
                    && ends_the_clause(sentence, subject)
                {
                    let pronoun: String = source
                        [sentence[subject].span.start..sentence[subject].span.end]
                        .iter()
                        .collect();
                    let agreed = in_cases_of(sentence[verb].get_ch(source), &verb_word);
                    lints.push(Lint {
                        span: Span::new(sentence[verb].span.start, sentence[subject].span.end),
                        lint_kind: LintKind::WordOrder,
                        suggestions: vec![Suggestion::ReplaceWith(
                            format!("{pronoun} {agreed}").chars().collect(),
                        )],
                        message: "An indirect question keeps the subject first: `how old she is`."
                            .to_owned(),
                        ..Default::default()
                    });
                    continue;
                }
                let Some(determiner) = next_word(sentence, verb) else {
                    continue;
                };
                let determiner_word = text(&sentence[determiner], source);
                if !DETERMINERS.contains(&determiner_word.as_str()) {
                    continue;
                }
                let mut noun = determiner;
                while let Some(next) = next_word(sentence, noun) {
                    noun = next;
                    if !sentence[next].kind.is_adjective() {
                        break;
                    }
                }
                if noun == determiner
                    || !sentence[noun].kind.is_noun()
                    || !ends_the_clause(sentence, noun)
                {
                    continue;
                }
                let Some(agreed) =
                    agreeing_verb(&determiner_word, &verb_word, &text(&sentence[noun], source))
                else {
                    continue;
                };
                let noun_phrase: String = source
                    [sentence[determiner].span.start..sentence[noun].span.end]
                    .iter()
                    .collect();
                let replacement = format!(
                    "{noun_phrase} {}",
                    in_cases_of(sentence[verb].get_ch(source), agreed)
                );
                lints.push(Lint {
                    span: Span::new(sentence[verb].span.start, sentence[noun].span.end),
                    lint_kind: LintKind::WordOrder,
                    suggestions: vec![Suggestion::ReplaceWith(replacement.chars().collect())],
                    message: "An indirect question keeps the subject first: `how unequal our country is`.".to_owned(),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Moves the verb after `how` plus an adjective to the end of the clause, as English indirect questions do."
    }
}

#[cfg(test)]
mod tests {
    use super::HowAdjIs;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut HowAdjIs, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut HowAdjIs, text),
            0,
            "HowAdjIs fired on {text:?}"
        );
    }

    #[test]
    fn the_verb_moves_to_the_end() {
        assert_eq!(
            fixes("which is kinda sad bc this show how inequal is our country"),
            ["which is kinda sad bc this show how inequal our country is"]
        );
        assert_eq!(
            fixes("I know how hard is the exam."),
            ["I know how hard the exam is."]
        );
        assert_eq!(
            fixes("She explained how long are the meetings."),
            ["She explained how long the meetings are."]
        );
        assert_eq!(
            fixes("We should see how good was the result."),
            ["We should see how good the result was."]
        );
        assert_eq!(
            fixes("Let me explain how ugly is his layout."),
            ["Let me explain how ugly his layout is."]
        );
        assert_eq!(
            fixes("which is kinda sad bc this show how unequal is our country"),
            ["which is kinda sad bc this show how unequal our country is"]
        );
    }

    #[test]
    fn a_pronoun_subject_moves_to_the_front() {
        assert_eq!(
            fixes("do you know how old is she"),
            ["do you know how old she is"]
        );
        assert_eq!(fixes("tell me how tall is he"), ["tell me how tall he is"]);
        assert_eq!(
            fixes("i wonder how good is it"),
            ["i wonder how good it is"]
        );
        assert_eq!(
            fixes("she explained how cold were they"),
            ["she explained how cold they were"]
        );
    }

    #[test]
    fn a_reporting_verb_counts_in_any_of_its_forms() {
        assert_eq!(fixes("i asked how old is she"), ["i asked how old she is"]);
        assert_eq!(
            fixes("she asks how long is the trip"),
            ["she asks how long the trip is"]
        );
        assert_eq!(
            fixes("he said how good is the food"),
            ["he said how good the food is"]
        );
        assert_eq!(
            fixes("i wondered how far is the airport"),
            ["i wondered how far the airport is"]
        );
        assert_eq!(
            fixes("they noticed how slow is the build"),
            ["they noticed how slow the build is"]
        );
    }

    #[test]
    fn a_shouted_pronoun_keeps_the_case_of_the_verb() {
        assert_eq!(
            fixes("i wonder how good IS IT"),
            ["i wonder how good IT IS"]
        );
    }

    #[test]
    fn direct_questions_keep_their_order() {
        allows("How hard is the exam?");
        allows("how big is the file");
        allows("How good is your english?");
        allows("How old is she?");
        allows("how tall is he");
        allows("I know how it works.");
        allows("This shows how fast the build is.");
        allows("They noticed how well the team did.");
        allows("I know how hard the exam is.");
    }

    #[test]
    fn a_plural_phrase_takes_a_plural_verb() {
        assert_eq!(
            fixes("I know how hard is these exams."),
            ["I know how hard these exams are."]
        );
        assert_eq!(
            fixes("I know how far is those servers."),
            ["I know how far those servers are."]
        );
        assert_eq!(
            fixes("She explained how old was those machines."),
            ["She explained how old those machines were."]
        );
        assert_eq!(
            fixes("She explained how long are the meetings."),
            ["She explained how long the meetings are."]
        );
        assert_eq!(
            fixes("I KNOW HOW HARD IS THESE EXAMS"),
            ["I KNOW HOW HARD THESE EXAMS ARE"]
        );
    }

    #[test]
    fn a_verb_that_would_not_agree_is_left_alone() {
        allows("I know how hard is the news.");
        allows("I know how hard is these stuff.");
        allows("I know how big are the house.");
        allows("I know how big are the children.");
    }

    #[test]
    fn reads_each_line_of_a_pasted_fragment_on_its_own() {
        assert_eq!(
            fixes("tell me how old is she\ni want to see how good is our design"),
            [
                "tell me how old she is\ni want to see how good is our design",
                "tell me how old is she\ni want to see how good our design is",
            ]
        );
    }

    #[test]
    fn an_adjective_before_the_noun_is_fine() {
        assert_eq!(
            fixes("He told me how nice is his new car."),
            ["He told me how nice his new car is."]
        );
        assert_eq!(
            fixes("I know how hard is the new exam."),
            ["I know how hard the new exam is."]
        );
    }
}
