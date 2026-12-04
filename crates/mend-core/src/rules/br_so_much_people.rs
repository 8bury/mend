use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Punctuation, Span, Token, TokenKind, TokenStringExt};

pub struct SoMuchPeople;

const PLURAL: &[&str] = &["people", "persons", "children", "women", "men", "teens"];
const MASS: &[&str] = &[
    "news",
    "physics",
    "mathematics",
    "politics",
    "economics",
    "ethics",
    "statistics",
    "species",
    "series",
    "means",
    "goods",
    "data",
    "media",
    "premises",
    "thanks",
];
const VOCATIVES: &[&str] = &["guys", "folks", "y'all", "everyone", "everybody"];
const UNCOUNTABLE: &[&str] = &[
    "work",
    "time",
    "money",
    "information",
    "advice",
    "homework",
    "feedback",
    "progress",
    "traffic",
    "water",
    "food",
    "coffee",
    "music",
    "fun",
    "luck",
    "help",
    "trouble",
    "research",
    "equipment",
    "furniture",
    "knowledge",
    "patience",
    "energy",
    "effort",
    "noise",
    "rain",
    "snow",
    "damage",
    "stuff",
    "evidence",
    "experience",
];
const PLURALIZED_UNCOUNTABLE: &[(&str, &str)] = &[
    ("informations", "information"),
    ("advices", "advice"),
    ("feedbacks", "feedback"),
    ("equipments", "equipment"),
    ("homeworks", "homework"),
    ("furnitures", "furniture"),
    ("softwares", "software"),
    ("luggages", "luggage"),
    ("baggages", "baggage"),
    ("researches", "research"),
    ("knowledges", "knowledge"),
    ("evidences", "evidence"),
];
const DEGREE_ADVERBS: &[&str] = &["too", "so", "how", "as"];
const AUXILIARIES: &[&str] = &[
    "am", "are", "can", "could", "did", "do", "does", "had", "has", "have", "is", "may", "might",
    "must", "shall", "should", "was", "were", "will", "would",
];
const MAX_MODIFIERS: usize = 3;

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

fn is_uncountable(token: &Token, source: &[char]) -> bool {
    if token.kind.is_plural_noun() {
        return false;
    }
    let word = text(token, source);
    UNCOUNTABLE.contains(&word.as_str()) || token.kind.is_mass_noun()
}

fn modifies_a_plural(tokens: &[Token], index: usize) -> bool {
    let mut steps = 0;
    let mut hyphen = false;
    for token in tokens.iter().skip(index + 1) {
        if token.kind.is_whitespace() {
            continue;
        }
        if matches!(token.kind, TokenKind::Punctuation(Punctuation::Hyphen)) {
            hyphen = true;
            continue;
        }
        if !token.kind.is_word() {
            return false;
        }
        let kind = &token.kind;
        if kind.is_plural_noun() {
            return true;
        }
        if !hyphen
            && (kind.is_conjunction()
                || kind.is_pronoun()
                || kind.is_determiner()
                || kind.is_preposition())
        {
            return false;
        }
        hyphen = false;
        steps += 1;
        if steps > MAX_MODIFIERS {
            return false;
        }
    }
    false
}

impl Linter for SoMuchPeople {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() {
                    continue;
                }
                let quantifier = text(&sentence[index], source);
                if quantifier != "much" && quantifier != "many" {
                    continue;
                }
                let Some(noun) = next_word(sentence, index) else {
                    continue;
                };
                let word = text(&sentence[noun], source);
                if quantifier == "much" {
                    if MASS.contains(&word.as_str()) || VOCATIVES.contains(&word.as_str()) {
                        continue;
                    }
                    let kind = &sentence[noun].kind;
                    if kind.is_auxiliary_verb() || AUXILIARIES.contains(&word.as_str()) {
                        continue;
                    }
                    if kind.is_mass_noun() {
                        continue;
                    }
                    if !kind.is_plural_noun() && !PLURAL.contains(&word.as_str()) {
                        continue;
                    }
                    let original = sentence[index].get_ch(source);
                    lints.push(Lint {
                        span: sentence[index].span,
                        lint_kind: LintKind::Agreement,
                        suggestions: vec![Suggestion::replace_with_match_case_str(
                            "many", original,
                        )],
                        message:
                            "A countable plural takes `many`: `so many people`, `too many things`."
                                .to_owned(),
                        ..Default::default()
                    });
                    continue;
                }
                if let Some(&(_, singular)) = PLURALIZED_UNCOUNTABLE
                    .iter()
                    .find(|&&(plural, _)| plural == word)
                    && !modifies_a_plural(sentence, noun)
                {
                    let span = Span::new(sentence[index].span.start, sentence[noun].span.end);
                    let original = &source[span.start..span.end];
                    let has_degree = previous_word(sentence, index).is_some_and(|prev| {
                        DEGREE_ADVERBS.contains(&text(&sentence[prev], source).as_str())
                    });
                    let replacement = if has_degree {
                        format!("much {singular}")
                    } else {
                        format!("a lot of {singular}")
                    };
                    lints.push(Lint {
                        span,
                        lint_kind: LintKind::Agreement,
                        suggestions: vec![Suggestion::replace_with_match_case_str(
                            &replacement,
                            original,
                        )],
                        message: format!(
                            "`{singular}` is uncountable, so use `{replacement}` instead of `many {word}`."
                        ),
                        ..Default::default()
                    });
                    continue;
                }
                if !is_uncountable(&sentence[noun], source) || modifies_a_plural(sentence, noun) {
                    continue;
                }
                let original = sentence[index].get_ch(source);
                lints.push(Lint {
                    span: sentence[index].span,
                    lint_kind: LintKind::Agreement,
                    suggestions: vec![Suggestion::replace_with_match_case_str("much", original)],
                    message: format!("`{word}` is uncountable, so it takes `much`: `much {word}`."),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags `much` before a plural countable noun and `many` before an uncountable one."
    }
}

#[cfg(test)]
mod tests {
    use super::SoMuchPeople;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut SoMuchPeople, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut SoMuchPeople, text),
            0,
            "SoMuchPeople fired on {text:?}"
        );
    }

    #[test]
    fn much_before_a_verb_stays_much() {
        allows("I forgot how much does it cost.");
        allows("Do you know how much does it cost?");
        allows("how much does this cost");
        allows("I wonder how much is left.");
        allows("Tell me how much was spent.");
    }

    #[test]
    fn much_becomes_many_before_a_plural() {
        assert_eq!(
            fixes("there's so much people that could help build it"),
            ["there's so many people that could help build it"]
        );
        assert_eq!(
            fixes("I have too much things to do."),
            ["I have too many things to do."]
        );
        assert_eq!(
            fixes("How much friends do you have?"),
            ["How many friends do you have?"]
        );
        assert_eq!(
            fixes("Much people came to the talk."),
            ["Many people came to the talk."]
        );
        assert_eq!(
            fixes("So much meetings this week."),
            ["So many meetings this week."]
        );
        assert_eq!(
            fixes("there's too much emails in my inbox"),
            ["there's too many emails in my inbox"]
        );
    }

    #[test]
    fn leaves_mass_nouns_and_adjectives_alone() {
        allows("I spent so much time on this.");
        allows("We had so much fun yesterday.");
        allows("This one is so much better.");
        allows("There is too much news about AI.");
        allows("I forgot how much it costs.");
        allows("Thanks so much guys.");
        allows("Thanks so much folks, I owe you one.");
        allows("Much appreciated.");
        allows("There is too much traffic today.");
        allows("So much data to parse.");
        allows("There is not much i still want to know.");
    }

    #[test]
    fn mass_nouns_ending_in_s_stay_much() {
        allows("There is too much news today.");
        allows("So much physics in that paper.");
        allows("So much series to watch this year.");
        allows("Too much mathematics in this course.");
        allows("So much politics at the dinner table.");
        allows("So much species diversity here.");
    }

    #[test]
    fn many_becomes_much_before_an_uncountable() {
        assert_eq!(
            fixes("we have many work to do today"),
            ["we have much work to do today"]
        );
        assert_eq!(fixes("too many money"), ["too much money"]);
        assert_eq!(
            fixes("i have many homework today"),
            ["i have much homework today"]
        );
        assert_eq!(fixes("Many advice here"), ["Much advice here"]);
        assert_eq!(
            fixes("she has too many patience"),
            ["she has too much patience"]
        );
    }

    #[test]
    fn ordinary_casual_sentences_stay_alone() {
        allows("I spent so much time on this.");
        allows("We had so much fun.");
        allows("There is too much traffic today.");
        allows("So many people came.");
        allows("How many hours did it take?");
        allows("How much does it cost?");
        allows("Much appreciated.");
        allows("This one is so much better.");
        allows("Much of it was lost.");
        allows("How much is left?");
        allows("Too many questions.");
        allows("Many thanks.");
        allows("Much as I love it, it is slow.");
        allows("So much attention for one bug.");
        allows("How much water do you need?");
        assert_eq!(fixes("so much people"), ["so many people"]);
        assert_eq!(fixes("too many money"), ["too much money"]);
    }

    #[test]
    fn an_uncountable_modifying_a_plural_keeps_many() {
        allows("many work hours");
        allows("many research papers");
        allows("many time zones");
        allows("many coffee shops");
        allows("many music festivals");
        allows("many food trucks");
        allows("many people");
        allows("many coffee shop owners");
        allows("many time zone conversions");
        allows("We have many work related tasks.");
        allows("We need many work-from-home days.");
    }

    #[test]
    fn many_before_pluralized_uncountable_is_fixed() {
        assert_eq!(
            fixes("he gave me many feedbacks"),
            ["he gave me a lot of feedback"]
        );
        assert_eq!(
            fixes("she gave us many advices"),
            ["she gave us a lot of advice"]
        );
        assert_eq!(
            fixes("there is too many informations here"),
            ["there is too much information here"]
        );
        assert_eq!(
            fixes("how many equipments do we need"),
            ["how much equipment do we need"]
        );
    }
}
