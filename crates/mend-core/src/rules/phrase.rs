use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Token, TokenStringExt};

type WordSet = &'static [&'static str];
type WordMap = &'static [(&'static str, &'static [&'static str])];

pub struct Phrase {
    description: &'static str,
    message: &'static str,
    kind: LintKind,
    words: WordMap,
    before: &'static [WordSet],
    after: &'static [&'static [WordSet]],
    unless_next: WordSet,
    only_next: WordSet,
}

fn previous_word(tokens: &[Token], index: usize) -> Option<usize> {
    let mut cursor = index;
    while cursor > 0 {
        cursor -= 1;
        if tokens[cursor].kind.is_word_like() {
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
        if tokens[cursor].kind.is_word_like() {
            return Some(cursor);
        }
        if !tokens[cursor].kind.is_whitespace() {
            return None;
        }
        cursor += 1;
    }
    None
}

fn normalize(text: &str) -> String {
    text.to_lowercase().replace('\u{2019}', "'")
}

fn in_set(set: WordSet, token: &Token, source: &[char]) -> bool {
    if set.contains(&"*") && token.kind.is_word_like() {
        return true;
    }
    if set.contains(&"#") && token.kind.is_number() {
        return true;
    }
    let text = normalize(&token.get_str(source));
    set.iter().any(|entry| *entry == text)
}

impl Phrase {
    fn before_matches(&self, tokens: &[Token], source: &[char], trigger: usize) -> bool {
        let mut cursor = trigger;
        for set in self.before {
            let Some(found) = previous_word(tokens, cursor) else {
                return false;
            };
            if !in_set(set, &tokens[found], source) {
                return false;
            }
            cursor = found;
        }
        true
    }

    fn after_matches(&self, tokens: &[Token], source: &[char], trigger: usize) -> Option<usize> {
        if self.after.is_empty() {
            return Some(trigger);
        }
        self.after.iter().find_map(|alternative| {
            let mut cursor = trigger;
            for set in *alternative {
                let found = next_word(tokens, cursor)?;
                if !in_set(set, &tokens[found], source) {
                    return None;
                }
                cursor = found;
            }
            Some(cursor)
        })
    }

    fn skipped_by_guard(&self, tokens: &[Token], source: &[char], end: usize) -> bool {
        if self.unless_next.is_empty() {
            return false;
        }
        next_word(tokens, end).is_some_and(|found| in_set(self.unless_next, &tokens[found], source))
    }

    fn allowed_next(&self, tokens: &[Token], source: &[char], end: usize) -> bool {
        if self.only_next.is_empty() {
            return true;
        }
        next_word(tokens, end).is_none_or(|found| in_set(self.only_next, &tokens[found], source))
    }
}

impl Linter for Phrase {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut found = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() {
                    continue;
                }
                let token = &sentence[index];
                let text = normalize(&token.get_str(source));
                let Some((_, replacements)) = self.words.iter().find(|(word, _)| *word == text)
                else {
                    continue;
                };
                if !self.before_matches(sentence, source, index) {
                    continue;
                }
                let Some(end) = self.after_matches(sentence, source, index) else {
                    continue;
                };
                if self.skipped_by_guard(sentence, source, end) {
                    continue;
                }
                if !self.allowed_next(sentence, source, end) {
                    continue;
                }
                let original = token.get_ch(source);
                let curly = original.contains(&'\u{2019}');
                found.push(Lint {
                    span: token.span,
                    lint_kind: self.kind,
                    suggestions: replacements
                        .iter()
                        .map(|replacement| {
                            if curly && replacement.contains('\'') {
                                let styled = replacement.replace('\'', "\u{2019}");
                                Suggestion::replace_with_match_case_str(&styled, original)
                            } else {
                                Suggestion::replace_with_match_case_str(replacement, original)
                            }
                        })
                        .collect(),
                    message: self.message.to_owned(),
                    ..Default::default()
                });
            }
        }
        found
    }

    fn description(&self) -> &str {
        self.description
    }
}

const SINGULAR_PEOPLE: WordSet = &[
    "everybody",
    "everyone",
    "nobody",
    "somebody",
    "someone",
    "anybody",
    "anyone",
];
const OBJECT_PRONOUNS: WordSet = &["me", "us", "him", "her", "them"];
const SPOKEN_OBJECTS: WordSet = &[
    "the",
    "a",
    "an",
    "this",
    "that",
    "it",
    "how",
    "why",
    "what",
    "when",
    "where",
    "which",
    "anything",
    "something",
    "everything",
    "nothing",
];
const DETERMINERS: WordSet = &[
    "a", "an", "the", "this", "that", "my", "our", "your", "his", "her", "their",
];
const POSSESSIVES: WordSet = &["the", "my", "our", "this", "that"];

const QUESTION_WORDS: WordSet = &["question", "questions"];
const QUESTION_HEADS: WordSet = &[
    "list", "lists", "mark", "marks", "bank", "banks", "set", "sets",
];
const ARTICLES: WordSet = &["a", "an"];
const SCREEN_NOUNS: WordSet = &[
    "movie",
    "movies",
    "film",
    "films",
    "series",
    "show",
    "shows",
    "match",
    "matches",
    "game",
    "games",
    "tv",
    "news",
    "talk",
    "talks",
    "lecture",
    "lectures",
    "video",
    "videos",
    "presentation",
    "presentations",
    "concert",
    "concerts",
    "episode",
    "episodes",
    "stream",
    "streams",
    "webinar",
    "webinars",
    "documentary",
    "keynote",
];
const DEPARTURES: WordSet = &["bus", "train", "flight", "plane", "boat", "ferry"];
const QUANTITIES: WordSet = &[
    "#", "a", "an", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    "eleven", "twelve", "few", "couple", "many", "several", "some",
];
const TIME_UNITS: WordSet = &["years", "months", "weeks", "days", "hours"];
const AFTER_OBJECT: WordSet = &[
    "yesterday",
    "today",
    "tonight",
    "tomorrow",
    "morning",
    "afternoon",
    "evening",
    "noon",
    "week",
    "weekend",
    "month",
    "year",
    "summer",
    "winter",
    "again",
    "twice",
    "already",
    "always",
    "never",
    "usually",
    "often",
    "sometimes",
    "soon",
    "later",
    "last",
    "next",
    "this",
    "that",
    "these",
    "those",
    "every",
    "each",
    "all",
    "another",
    "at",
    "on",
    "in",
    "by",
    "before",
    "after",
    "until",
    "during",
    "while",
    "when",
    "because",
    "so",
    "and",
    "but",
    "or",
    "then",
    "if",
    "which",
    "too",
    "as",
    "for",
    "from",
    "to",
    "is",
    "was",
    "are",
    "were",
    "will",
    "would",
    "had",
    "has",
    "have",
    "did",
    "does",
    "do",
    "can",
    "could",
    "should",
    "not",
];

pub fn rules() -> Vec<(&'static str, Phrase)> {
    vec![
        (
            "BrPeopleIs",
            Phrase {
                description: "Flags `the people is` and friends, because `people` is plural in English.",
                message: "`people` is plural, so use `are`, `were` or `have`.",
                kind: LintKind::Agreement,
                words: &[
                    ("is", &["are"]),
                    ("was", &["were"]),
                    ("has", &["have"]),
                    ("isn't", &["aren't"]),
                    ("wasn't", &["weren't"]),
                    ("hasn't", &["haven't"]),
                ],
                before: &[&["people"]],
                after: &[],
                unless_next: &[],
                only_next: &[],
            },
        ),
        (
            "BrEverybodyAre",
            Phrase {
                description: "Flags `everybody are`, since indefinite pronouns take a singular verb.",
                message: "`everybody`, `everyone` and friends take a singular verb: `everybody is`.",
                kind: LintKind::Agreement,
                words: &[
                    ("are", &["is"]),
                    ("were", &["was"]),
                    ("have", &["has"]),
                    ("aren't", &["isn't"]),
                    ("weren't", &["wasn't"]),
                ],
                before: &[SINGULAR_PEOPLE],
                after: &[],
                unless_next: &[],
                only_next: &[],
            },
        ),
        (
            "BrMakeAQuestion",
            Phrase {
                description: "Rewrites `make a question` to `ask a question`.",
                message: "English does not `make` a question: you `ask` it.",
                kind: LintKind::WordChoice,
                words: &[
                    ("make", &["ask"]),
                    ("makes", &["asks"]),
                    ("made", &["asked"]),
                    ("making", &["asking"]),
                ],
                before: &[],
                after: &[&[ARTICLES, QUESTION_WORDS], &[QUESTION_WORDS]],
                unless_next: QUESTION_HEADS,
                only_next: &[],
            },
        ),
        (
            "BrAssistMovie",
            Phrase {
                description: "Rewrites `assist a movie` to `watch a movie`, since `assist` means to help.",
                message: "English `watches` a movie, a match or a show; `assist` means to help someone.",
                kind: LintKind::WordChoice,
                words: &[
                    ("assist", &["watch"]),
                    ("assisted", &["watched"]),
                    ("assisting", &["watching"]),
                ],
                before: &[],
                after: &[
                    &[DETERMINERS, SCREEN_NOUNS],
                    &[DETERMINERS, &["*"], SCREEN_NOUNS],
                ],
                unless_next: &[],
                only_next: AFTER_OBJECT,
            },
        ),
        (
            "BrLoseTheBus",
            Phrase {
                description: "Rewrites `lose the bus` to `miss the bus`.",
                message: "When you arrive too late, you `miss` the bus or the train, and you `lose` an object.",
                kind: LintKind::WordChoice,
                words: &[
                    ("lose", &["miss"]),
                    ("loses", &["misses"]),
                    ("lost", &["missed"]),
                    ("losing", &["missing"]),
                ],
                before: &[],
                after: &[&[POSSESSIVES, DEPARTURES]],
                unless_next: &[],
                only_next: AFTER_OBJECT,
            },
        ),
        (
            "BrSayMe",
            Phrase {
                description: "Rewrites `say me` to `tell me`.",
                message: "You `tell` someone something and you `say` something, so it is `tell me`.",
                kind: LintKind::Grammar,
                words: &[
                    ("say", &["tell"]),
                    ("says", &["tells"]),
                    ("said", &["told"]),
                    ("saying", &["telling"]),
                ],
                before: &[],
                after: &[&[OBJECT_PRONOUNS, SPOKEN_OBJECTS]],
                unless_next: &[],
                only_next: &[],
            },
        ),
        (
            "BrSinceYears",
            Phrase {
                description: "Flags `since` with a length of time, where English wants `for`.",
                message: "A length of time takes `for`: `for 3 years`. `since` marks the start, like `since 2021`.",
                kind: LintKind::Usage,
                words: &[("since", &["for"])],
                before: &[],
                after: &[
                    &[QUANTITIES, TIME_UNITS],
                    &[ARTICLES, QUANTITIES, TIME_UNITS],
                ],
                unless_next: &["ago"],
                only_next: &[],
            },
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::rules;
    use crate::rules::support;

    fn linter(name: &str) -> super::Phrase {
        rules()
            .into_iter()
            .find(|(key, _)| *key == name)
            .unwrap_or_else(|| panic!("{name} is in the pack"))
            .1
    }

    fn fixes(name: &str, text: &str) -> Vec<String> {
        support::fixes(&mut linter(name), text)
    }

    fn allows(name: &str, text: &str) {
        let count = support::lint_count(&mut linter(name), text);
        assert_eq!(count, 0, "{name} fired on {text:?}");
    }

    #[test]
    fn people_is_becomes_are() {
        assert_eq!(
            fixes("BrPeopleIs", "The people is very excited."),
            ["The people are very excited."]
        );
        assert_eq!(
            fixes("BrPeopleIs", "The people was tired."),
            ["The people were tired."]
        );
        assert_eq!(
            fixes("BrPeopleIs", "Most people has a phone."),
            ["Most people have a phone."]
        );
        assert_eq!(
            fixes("BrPeopleIs", "People is strange."),
            ["People are strange."]
        );
        allows("BrPeopleIs", "The people are excited.");
        allows("BrPeopleIs", "The peoples of the world are diverse.");
        allows("BrPeopleIs", "young_people_is_a_field");
        allows("BrPeopleIs", "The people, is it too loud?");
    }

    #[test]
    fn people_is_becomes_are_in_contractions() {
        assert_eq!(
            fixes("BrPeopleIs", "The people isn't happy."),
            ["The people aren't happy."]
        );
        assert_eq!(
            fixes("BrPeopleIs", "The people wasn't tired."),
            ["The people weren't tired."]
        );
        assert_eq!(
            fixes("BrPeopleIs", "The people hasn't decided."),
            ["The people haven't decided."]
        );
        assert_eq!(
            fixes("BrPeopleIs", "The people isn\u{2019}t happy."),
            ["The people aren\u{2019}t happy."]
        );
        assert_eq!(
            fixes("BrPeopleIs", "The People Isn't Happy."),
            ["The People Aren't Happy."]
        );
        allows("BrPeopleIs", "The people aren't happy.");
        allows("BrPeopleIs", "The people weren't tired.");
    }

    #[test]
    fn everybody_are_becomes_is() {
        assert_eq!(
            fixes("BrEverybodyAre", "Everybody are using AI now."),
            ["Everybody is using AI now."]
        );
        assert_eq!(
            fixes("BrEverybodyAre", "Everyone were happy."),
            ["Everyone was happy."]
        );
        assert_eq!(
            fixes("BrEverybodyAre", "Nobody have seen it."),
            ["Nobody has seen it."]
        );
        assert_eq!(
            fixes("BrEverybodyAre", "Someone are at the door."),
            ["Someone is at the door."]
        );
        allows("BrEverybodyAre", "Everybody is using AI now.");
        allows("BrEverybodyAre", "Everybody, are you ready?");
        allows("BrEverybodyAre", "The people are ready.");
        allows("BrEverybodyAre", "Everyone I know are here.");
    }

    #[test]
    fn everybody_are_becomes_is_in_contractions() {
        assert_eq!(
            fixes("BrEverybodyAre", "Everybody aren't ready."),
            ["Everybody isn't ready."]
        );
        assert_eq!(
            fixes("BrEverybodyAre", "Everyone weren't happy."),
            ["Everyone wasn't happy."]
        );
        allows("BrEverybodyAre", "Everybody isn't ready.");
        allows("BrEverybodyAre", "Nobody haven't seen it.");
    }

    #[test]
    fn make_a_question_becomes_ask() {
        assert_eq!(
            fixes("BrMakeAQuestion", "Can I make a question?"),
            ["Can I ask a question?"]
        );
        assert_eq!(
            fixes("BrMakeAQuestion", "She makes a question about it."),
            ["She asks a question about it."]
        );
        assert_eq!(
            fixes("BrMakeAQuestion", "He made a question in the exam."),
            ["He asked a question in the exam."]
        );
        assert_eq!(
            fixes("BrMakeAQuestion", "I am making questions for the quiz app."),
            ["I am asking questions for the quiz app."]
        );
        allows("BrMakeAQuestion", "Can I ask a question?");
        allows("BrMakeAQuestion", "Make a question list for the interview.");
        allows("BrMakeAQuestion", "We asked the team for questions.");
        allows("BrMakeAQuestion", "The team made a questionnaire.");
    }

    #[test]
    fn assist_a_movie_becomes_watch() {
        assert_eq!(
            fixes("BrAssistMovie", "I assisted a movie last night."),
            ["I watched a movie last night."]
        );
        assert_eq!(
            fixes("BrAssistMovie", "We assist the match tonight."),
            ["We watch the match tonight."]
        );
        assert_eq!(
            fixes("BrAssistMovie", "She is assisting the series."),
            ["She is watching the series."]
        );
        assert_eq!(
            fixes("BrAssistMovie", "They assist a show every week."),
            ["They watch a show every week."]
        );
        assert_eq!(
            fixes("BrAssistMovie", "I assisted the TV last night."),
            ["I watched the TV last night."]
        );
        assert_eq!(
            fixes("BrAssistMovie", "We assist the news at eight."),
            ["We watch the news at eight."]
        );
        assert_eq!(
            fixes("BrAssistMovie", "I assisted a great talk yesterday."),
            ["I watched a great talk yesterday."]
        );
        assert_eq!(
            fixes("BrAssistMovie", "She assisted a cool lecture."),
            ["She watched a cool lecture."]
        );
        allows("BrAssistMovie", "I assisted the client with the setup.");
        allows("BrAssistMovie", "The tool assists the user in the flow.");
        allows("BrAssistMovie", "We watched a movie last night.");
        allows("BrAssistMovie", "She assists a customer on the call.");
        allows(
            "BrAssistMovie",
            "It assists the video pipeline in production.",
        );
        allows("BrAssistMovie", "He assists the video team.");
        allows("BrAssistMovie", "The tool assists the game engine.");
        allows("BrAssistMovie", "The team assists the film crew.");
        allows("BrAssistMovie", "She assisted the planning phase.");
    }

    #[test]
    fn lose_the_bus_becomes_miss() {
        assert_eq!(
            fixes("BrLoseTheBus", "I lost the bus this morning."),
            ["I missed the bus this morning."]
        );
        assert_eq!(
            fixes("BrLoseTheBus", "She loses the train every day."),
            ["She misses the train every day."]
        );
        assert_eq!(
            fixes("BrLoseTheBus", "We were losing the flight."),
            ["We were missing the flight."]
        );
        assert_eq!(
            fixes("BrLoseTheBus", "I lost the bus yesterday."),
            ["I missed the bus yesterday."]
        );
        assert_eq!(
            fixes("BrLoseTheBus", "We lost the plane."),
            ["We missed the plane."]
        );
        assert_eq!(
            fixes("BrLoseTheBus", "I lost the boat and took the ferry."),
            ["I missed the boat and took the ferry."]
        );
        assert_eq!(
            fixes("BrLoseTheBus", "We lost the flight to Rio."),
            ["We missed the flight to Rio."]
        );
        assert_eq!(
            fixes("BrLoseTheBus", "I lost the bus to the airport."),
            ["I missed the bus to the airport."]
        );
        allows("BrLoseTheBus", "I lost my keys.");
        allows("BrLoseTheBus", "The team lost the game.");
        allows("BrLoseTheBus", "I missed the bus this morning.");
        allows("BrLoseTheBus", "We lost the connection.");
        allows("BrLoseTheBus", "I lost my bus ticket.");
        allows("BrLoseTheBus", "I lost the train of thought.");
        allows("BrLoseTheBus", "I lost the train ticket.");
        allows("BrLoseTheBus", "I lost the meeting notes.");
        allows("BrLoseTheBus", "I lost the flight plan.");
        allows("BrLoseTheBus", "I lost my class notes.");
        allows("BrLoseTheBus", "Don't lose the meeting.");
        allows("BrLoseTheBus", "We lost the meeting recording.");
        allows("BrLoseTheBus", "I lost the plane ticket somewhere.");
    }

    #[test]
    fn say_me_becomes_tell() {
        assert_eq!(
            fixes("BrSayMe", "Can you say me the time?"),
            ["Can you tell me the time?"]
        );
        assert_eq!(
            fixes("BrSayMe", "She said me the truth."),
            ["She told me the truth."]
        );
        assert_eq!(
            fixes("BrSayMe", "He says them the rules."),
            ["He tells them the rules."]
        );
        assert_eq!(
            fixes("BrSayMe", "I am saying him the plan."),
            ["I am telling him the plan."]
        );
        assert_eq!(
            fixes("BrSayMe", "Can you say me the time too?"),
            ["Can you tell me the time too?"]
        );
        assert_eq!(
            fixes("BrSayMe", "Say me something too."),
            ["Tell me something too."]
        );
        allows("BrSayMe", "Can you tell me the time?");
        allows("BrSayMe", "Please say me too when you answer.");
        allows("BrSayMe", "Say the word and we ship.");
        allows("BrSayMe", "She said something about it.");
        allows("BrSayMe", "Say them out loud.");
    }

    #[test]
    fn since_years_becomes_for() {
        assert_eq!(
            fixes("BrSinceYears", "I work here since 3 years."),
            ["I work here for 3 years."]
        );
        assert_eq!(
            fixes("BrSinceYears", "She is ill since 2 weeks."),
            ["She is ill for 2 weeks."]
        );
        assert_eq!(
            fixes("BrSinceYears", "We waited since 5 hours."),
            ["We waited for 5 hours."]
        );
        assert_eq!(
            fixes("BrSinceYears", "It has been slow since 4 days."),
            ["It has been slow for 4 days."]
        );
        assert_eq!(
            fixes("BrSinceYears", "I live here since a few years."),
            ["I live here for a few years."]
        );
        assert_eq!(
            fixes("BrSinceYears", "She has been away since a couple months."),
            ["She has been away for a couple months."]
        );
        allows("BrSinceYears", "I work here since 2021.");
        allows("BrSinceYears", "I work here for 3 years.");
        allows("BrSinceYears", "The build is slower since 3 years ago.");
        allows("BrSinceYears", "We have been friends since then.");
        allows(
            "BrSinceYears",
            "I have worked here since the days in college.",
        );
        allows(
            "BrSinceYears",
            "I have known her since my years at university.",
        );
        allows("BrSinceYears", "We have been friends since those years.");
    }
}
