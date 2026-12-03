use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Token, TokenStringExt};

pub struct InAtPlace;

const DETERMINERS: &[&str] = &[
    "the", "a", "an", "this", "that", "my", "our", "your", "his", "her", "their",
];
const EVENT_NOUNS: &[&str] = &[
    "party",
    "concert",
    "meetup",
    "conference",
    "festival",
    "wedding",
    "funeral",
];
const POINT_NOUNS: &[&str] = &[
    "airport",
    "station",
    "hotel",
    "restaurant",
    "office",
    "party",
    "concert",
    "venue",
    "gate",
    "entrance",
    "door",
];
const ARRIVING: &[&str] = &["arrive", "arrives", "arrived", "arriving"];
const PRESENCE: &[&str] = &[
    "be", "am", "is", "are", "was", "were", "been", "being", "met", "saw", "seen",
];
const OCCASIONS: &[&str] = &[
    "time",
    "times",
    "chance",
    "opportunity",
    "moment",
    "trip",
    "visit",
];
const PHRASE_ENDS: &[&str] = &[
    "and",
    "but",
    "or",
    "so",
    "because",
    "with",
    "without",
    "for",
    "to",
    "on",
    "in",
    "at",
    "from",
    "by",
    "about",
    "after",
    "before",
    "during",
    "when",
    "while",
    "if",
    "that",
    "which",
    "who",
    "yesterday",
    "today",
    "tomorrow",
    "tonight",
    "last",
    "this",
    "next",
    "since",
    "until",
    "again",
    "too",
    "later",
    "early",
    "late",
];

fn text(token: &Token, source: &[char]) -> String {
    token
        .get_str(source)
        .to_lowercase()
        .replace('\u{2019}', "'")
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

fn arriving_before(tokens: &[Token], source: &[char], index: usize) -> bool {
    previous_word(tokens, index)
        .is_some_and(|previous| ARRIVING.contains(&text(&tokens[previous], source).as_str()))
}

fn is_copula(word: &str) -> bool {
    matches!(
        word,
        "be" | "am" | "is" | "are" | "was" | "were" | "been" | "being"
    ) || word.ends_with("'m")
        || word.ends_with("'re")
        || word.ends_with("'s")
}

fn copula_near_before(tokens: &[Token], source: &[char], index: usize) -> bool {
    let mut cursor = index;
    for _ in 0..2 {
        let Some(previous) = previous_word(tokens, cursor) else {
            return false;
        };
        if is_copula(&text(&tokens[previous], source)) {
            return true;
        }
        cursor = previous;
    }
    false
}

fn presence_before(tokens: &[Token], source: &[char], index: usize) -> bool {
    let Some(mut cursor) = previous_word(tokens, index) else {
        return false;
    };
    let mut steps = 0;
    let mut occasion = false;
    loop {
        let word = text(&tokens[cursor], source);
        if is_copula(&word) {
            return steps == 0 || occasion;
        }
        if PRESENCE.contains(&word.as_str()) || tokens[cursor].kind.is_verb() {
            return !copula_near_before(tokens, source, cursor);
        }
        if OCCASIONS.contains(&word.as_str()) {
            occasion = true;
        }
        if steps == 3 {
            return false;
        }
        steps += 1;
        let Some(previous) = previous_word(tokens, cursor) else {
            return false;
        };
        cursor = previous;
    }
}

fn ends_the_phrase(tokens: &[Token], source: &[char], index: usize) -> bool {
    if let Some(after) = tokens.get(index + 1)
        && (after.kind.is_hyphen() || after.kind.is_apostrophe())
    {
        return false;
    }
    match next_word(tokens, index) {
        None => true,
        Some(next) => PHRASE_ENDS.contains(&text(&tokens[next], source).as_str()),
    }
}

fn names_a_place(tokens: &[Token], source: &[char], index: usize) -> bool {
    let Some(determiner) = next_word(tokens, index) else {
        return false;
    };
    if !DETERMINERS.contains(&text(&tokens[determiner], source).as_str()) {
        return false;
    }
    let Some(noun) = next_word(tokens, determiner) else {
        return false;
    };
    let word = text(&tokens[noun], source);
    if EVENT_NOUNS.contains(&word.as_str()) {
        return ends_the_phrase(tokens, source, noun) && presence_before(tokens, source, index);
    }
    POINT_NOUNS.contains(&word.as_str())
        && arriving_before(tokens, source, index)
        && ends_the_phrase(tokens, source, noun)
}

impl Linter for InAtPlace {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() || text(&sentence[index], source) != "in" {
                    continue;
                }
                if !names_a_place(sentence, source, index) {
                    continue;
                }
                let original = sentence[index].get_ch(source);
                lints.push(Lint {
                    span: sentence[index].span,
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::replace_with_match_case_str("at", original)],
                    message: "An event or a place you reach takes `at`: `at the party`, `at the airport`.".to_owned(),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags `in` before an event or a place you arrive at: `we met at the party`."
    }
}

#[cfg(test)]
mod tests {
    use super::InAtPlace;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut InAtPlace, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut InAtPlace, text),
            0,
            "InAtPlace fired on {text:?}"
        );
    }

    #[test]
    fn an_event_takes_at() {
        assert_eq!(
            fixes("we met in the party last night"),
            ["we met at the party last night"]
        );
        assert_eq!(
            fixes("it was my first time in a concert"),
            ["it was my first time at a concert"]
        );
        assert_eq!(
            fixes("i saw her in the conference"),
            ["i saw her at the conference"]
        );
        assert_eq!(
            fixes("we talked in the meetup"),
            ["we talked at the meetup"]
        );
    }

    #[test]
    fn arriving_somewhere_takes_at() {
        assert_eq!(
            fixes("i arrived in the airport late"),
            ["i arrived at the airport late"]
        );
        assert_eq!(
            fixes("she arrives in the office early"),
            ["she arrives at the office early"]
        );
        assert_eq!(
            fixes("we were arriving in the station"),
            ["we were arriving at the station"]
        );
    }

    #[test]
    fn a_place_you_are_inside_stays_in() {
        allows("in the city");
        allows("in the car");
        allows("in the house");
        allows("arrived in brazil");
        allows("arrived in london");
        allows("at the party");
        allows("at the airport");
        allows("i work in the office");
        allows("the keys are in the door");
    }

    #[test]
    fn an_event_word_that_starts_a_compound_noun_stays_in() {
        allows("I'm in the conference room with the team.");
        allows("I'll join in the conference call in five minutes.");
        allows("The orchestra played in a concert hall downtown.");
        allows("There is no piano in the concert hall.");
        allows("The data is in the party database.");
        allows("We were in the festival lineup last year.");
        allows("she arrived in the office chair");
    }

    #[test]
    fn being_part_of_an_event_stays_in() {
        allows("She was a bridesmaid in the wedding.");
        allows("He is a leader in the party.");
        allows("he's a leader in the party");
        allows("they were volunteers in the conference");
    }

    #[test]
    fn an_uppercase_sentence_keeps_its_case() {
        assert_eq!(fixes("WE MET IN THE PARTY"), ["WE MET AT THE PARTY"]);
        assert_eq!(fixes("I'M IN THE FESTIVAL"), ["I'M AT THE FESTIVAL"]);
    }

    #[test]
    fn a_curly_apostrophe_counts_as_one() {
        assert_eq!(
            fixes("I\u{2019}m in the party"),
            ["I\u{2019}m at the party"]
        );
    }
}
