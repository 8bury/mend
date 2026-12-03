use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::{Document, Punctuation, Span, Token, TokenKind, TokenStringExt};

pub struct WasSince;

const SUBJECTS: &[&str] = &["i", "you", "he", "she", "it", "we", "they"];
const AUXILIARIES: &[&str] = &["was", "were"];
const PRESENT_AUXILIARIES: &[&str] = &["am", "is", "are"];
const DURATIVE: &[(&str, &str)] = &[
    ("live", "lived"),
    ("lives", "lived"),
    ("work", "worked"),
    ("works", "worked"),
    ("study", "studied"),
    ("studies", "studied"),
    ("play", "played"),
    ("plays", "played"),
    ("use", "used"),
    ("uses", "used"),
    ("wait", "waited"),
    ("waits", "waited"),
    ("teach", "taught"),
    ("teaches", "taught"),
    ("code", "coded"),
    ("codes", "coded"),
    ("run", "run"),
    ("runs", "run"),
    ("build", "built"),
    ("builds", "built"),
    ("write", "written"),
    ("writes", "written"),
    ("know", "known"),
    ("knows", "known"),
];
const PERFECT_AUXILIARIES: &[&str] = &["have", "has", "had", "been"];
const BOUNDARIES: &[&str] = &[
    "and", "but", "because", "so", "which", "who", "that", "when", "while", "although", "though",
    "if", "then", "plus",
];
const POINTS_IN_TIME: &[&str] = &[
    "last",
    "yesterday",
    "then",
    "forever",
    "childhood",
    "birth",
    "ever",
    "day",
    "always",
];
const WEEKDAYS: &[&str] = &[
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
const MONTHS: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];
const ANCHORS: &[&str] = &["beginning", "start", "end", "first", "day", "middle"];
const CLAUSE_VERBS: &[&str] = &[
    "was", "were", "is", "are", "am", "had", "has", "did", "does",
];
const ADVERBS: &[&str] = &[
    "not", "never", "always", "often", "usually", "still", "already", "just", "also", "both",
    "ever",
];
const RANKINGS: &[&str] = &[
    "best", "biggest", "fifth", "first", "fourth", "greatest", "hardest", "last", "latest",
    "longest", "only", "second", "third", "worst",
];
const DETERMINERS: &[&str] = &[
    "a", "an", "her", "his", "its", "my", "our", "the", "their", "your",
];

fn text(token: &Token, source: &[char]) -> String {
    token.get_str(source).to_lowercase()
}

fn is_boundary(token: &Token) -> bool {
    matches!(
        token.kind,
        TokenKind::Punctuation(
            Punctuation::Comma
                | Punctuation::Semicolon
                | Punctuation::Colon
                | Punctuation::Period
                | Punctuation::Bang
                | Punctuation::Question
        )
    )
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

fn since_in_clause(tokens: &[Token], source: &[char], index: usize) -> Option<usize> {
    let mut cursor = index + 1;
    while cursor < tokens.len() {
        if is_boundary(&tokens[cursor]) {
            return None;
        }
        if tokens[cursor].kind.is_word() {
            let word = text(&tokens[cursor], source);
            if word == "since" {
                return Some(cursor);
            }
            if BOUNDARIES.contains(&word.as_str()) {
                return None;
            }
        }
        cursor += 1;
    }
    None
}

fn starts_a_clause(tokens: &[Token], source: &[char], point: usize) -> bool {
    next_word(tokens, point)
        .is_some_and(|after| CLAUSE_VERBS.contains(&text(&tokens[after], source).as_str()))
}

fn starts_a_time(tokens: &[Token], source: &[char], since: usize) -> bool {
    let Some(point) = next_token(tokens, since) else {
        return false;
    };
    if tokens[point].kind.is_number() {
        return true;
    }
    if !tokens[point].kind.is_word() {
        return false;
    }
    let word = text(&tokens[point], source);
    if POINTS_IN_TIME.contains(&word.as_str())
        || WEEKDAYS.contains(&word.as_str())
        || MONTHS.contains(&word.as_str())
    {
        return !starts_a_clause(tokens, source, point);
    }
    if word != "the" {
        return false;
    }
    next_word(tokens, point).is_some_and(|anchor| {
        ANCHORS.contains(&text(&tokens[anchor], source).as_str())
            && !starts_a_clause(tokens, source, anchor)
    })
}

fn continues_to_now(tokens: &[Token], source: &[char], index: usize) -> bool {
    since_in_clause(tokens, source, index).is_some_and(|since| starts_a_time(tokens, source, since))
}

fn been(subject: &str) -> &'static str {
    match subject {
        "i" | "he" | "she" | "it" => "'s been",
        _ => "'ve been",
    }
}

fn naturally(subject: &str) -> &'static str {
    match subject {
        "he" | "she" | "it" => "'s",
        _ => "'ve",
    }
}

fn negative_have(subject: &str) -> &'static str {
    match subject {
        "he" | "she" | "it" => "hasn't",
        _ => "haven't",
    }
}

fn adverb_after(tokens: &[Token], source: &[char], index: usize) -> Option<usize> {
    next_word(tokens, index)
        .filter(|after| ADVERBS.contains(&text(&tokens[*after], source).as_str()))
}

fn been_span(
    tokens: &[Token],
    source: &[char],
    subject: usize,
    aux: usize,
) -> Option<(Span<char>, Vec<char>)> {
    let Some(adverb) = adverb_after(tokens, source, aux) else {
        let replacement = contract(&tokens[subject], source);
        return Some((
            Span::new(tokens[subject].span.start, tokens[aux].span.end),
            replacement.chars().collect(),
        ));
    };
    let word = text(&tokens[adverb], source);
    if word == "not" && adverb_after(tokens, source, adverb).is_some() {
        return None;
    }
    let original = tokens[subject].get_str(source);
    let lower = original.to_lowercase();
    let replacement = if word == "not" {
        format!("{original} {} been", negative_have(&lower))
    } else {
        format!("{original}{} {word} been", naturally(&lower))
    };
    Some((
        Span::new(tokens[subject].span.start, tokens[adverb].span.end),
        replacement.chars().collect(),
    ))
}

fn contract(subject: &Token, source: &[char]) -> String {
    let original = subject.get_str(source);
    let lower = original.to_lowercase();
    let verb = if lower == "i" {
        "'ve been"
    } else {
        been(&lower)
    };
    format!("{original}{verb}")
}

fn contracted_have(subject: &Token, source: &[char]) -> String {
    let original = subject.get_str(source);
    let lower = original.to_lowercase();
    format!("{original}{}", naturally(&lower))
}

fn participle(word: &str) -> Option<&'static str> {
    DURATIVE
        .iter()
        .find(|(form, _)| *form == word)
        .map(|(_, participle)| *participle)
}

fn subject_before(tokens: &[Token], source: &[char], index: usize) -> Option<usize> {
    let subject = previous_word(tokens, index)?;
    SUBJECTS
        .contains(&text(&tokens[subject], source).as_str())
        .then_some(subject)
}

fn reads_as_a_ranking(tokens: &[Token], source: &[char], aux: usize) -> bool {
    let Some(first) = next_word(tokens, aux) else {
        return false;
    };
    let word = text(&tokens[first], source);
    if RANKINGS.contains(&word.as_str()) {
        return true;
    }
    DETERMINERS.contains(&word.as_str())
        && next_word(tokens, first)
            .is_some_and(|second| RANKINGS.contains(&text(&tokens[second], source).as_str()))
}

fn been_lint(tokens: &[Token], source: &[char], aux: usize) -> Option<Lint> {
    let subject = subject_before(tokens, source, aux)?;
    if reads_as_a_ranking(tokens, source, aux) {
        return None;
    }
    if !continues_to_now(tokens, source, aux) {
        return None;
    }
    let (span, replacement) = been_span(tokens, source, subject, aux)?;
    Some(Lint {
        span,
        lint_kind: LintKind::Grammar,
        suggestions: vec![Suggestion::ReplaceWith(replacement)],
        message: "Something that started in the past and continues takes `have been`.".to_owned(),
        ..Default::default()
    })
}

fn progressive_lint(tokens: &[Token], source: &[char], aux: usize) -> Option<Lint> {
    let subject = subject_before(tokens, source, aux)?;
    let gerund = next_word(tokens, adverb_after(tokens, source, aux).unwrap_or(aux))?;
    if !tokens[gerund].kind.is_verb_progressive_form() {
        return None;
    }
    if !continues_to_now(tokens, source, aux) {
        return None;
    }
    let (span, replacement) = been_span(tokens, source, subject, aux)?;
    Some(Lint {
        span,
        lint_kind: LintKind::Grammar,
        suggestions: vec![Suggestion::ReplaceWith(replacement)],
        message: "Something that started in the past and continues takes `have been`.".to_owned(),
        ..Default::default()
    })
}

fn a_singular_noun_before(tokens: &[Token], source: &[char], index: usize) -> bool {
    let Some(noun) = previous_word(tokens, index) else {
        return false;
    };
    let kind = &tokens[noun].kind;
    if !kind.is_noun() || kind.is_plural_noun() || kind.is_pronoun() {
        return false;
    }
    let Some(before) = previous_word(tokens, noun) else {
        return true;
    };
    !PERFECT_AUXILIARIES.contains(&text(&tokens[before], source).as_str())
}

fn starts_a_noun_phrase(tokens: &[Token], index: usize) -> bool {
    next_word(tokens, index).is_some_and(|after| {
        let kind = &tokens[after].kind;
        kind.is_noun()
            && !kind.is_preposition()
            && !kind.is_conjunction()
            && !kind.is_adverb()
            && !kind.is_determiner()
            && !kind.is_pronoun()
            && !kind.is_verb()
    })
}

fn durative_lint(tokens: &[Token], source: &[char], verb: usize, participle: &str) -> Option<Lint> {
    if !continues_to_now(tokens, source, verb) {
        return None;
    }
    if let Some(subject) = subject_before(tokens, source, verb) {
        return Some(Lint {
            span: Span::new(tokens[subject].span.start, tokens[verb].span.end),
            lint_kind: LintKind::Grammar,
            suggestions: vec![Suggestion::ReplaceWith(
                format!("{} {participle}", contracted_have(&tokens[subject], source))
                    .chars()
                    .collect(),
            )],
            message:
                "Something that started in the past and continues takes `have` plus the participle."
                    .to_owned(),
            ..Default::default()
        });
    }
    if !a_singular_noun_before(tokens, source, verb) {
        return None;
    }
    if starts_a_noun_phrase(tokens, verb) {
        return None;
    }
    Some(Lint {
        span: tokens[verb].span,
        lint_kind: LintKind::Grammar,
        suggestions: vec![Suggestion::ReplaceWith(format!("has {participle}").chars().collect())],
        message: "A singular subject that started in the past and continues takes `has` plus the participle."
            .to_owned(),
        ..Default::default()
    })
}

impl Linter for WasSince {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() {
                    continue;
                }
                let word = text(&sentence[index], source);
                if AUXILIARIES.contains(&word.as_str()) {
                    lints.extend(been_lint(sentence, source, index));
                    continue;
                }
                if PRESENT_AUXILIARIES.contains(&word.as_str()) {
                    lints.extend(progressive_lint(sentence, source, index));
                    continue;
                }
                if let Some(participle) = participle(&word) {
                    lints.extend(durative_lint(sentence, source, index, participle));
                }
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Changes `I was ... since 2020` to `I have been ... since 2020` for actions that continue."
    }
}

#[cfg(test)]
mod tests {
    use super::WasSince;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut WasSince, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut WasSince, text),
            0,
            "WasSince fired on {text:?}"
        );
    }

    #[test]
    fn since_takes_the_present_perfect() {
        assert_eq!(
            fixes("I was a claude code user since the end of 2025."),
            ["I've been a claude code user since the end of 2025."]
        );
        assert_eq!(
            fixes("We were friends since childhood."),
            ["We've been friends since childhood."]
        );
        assert_eq!(
            fixes("She was a teacher since 2019."),
            ["She's been a teacher since 2019."]
        );
        assert_eq!(
            fixes("They were here since monday."),
            ["They've been here since monday."]
        );
        assert_eq!(
            fixes("He was sick since last week."),
            ["He's been sick since last week."]
        );
        assert_eq!(
            fixes("i was waiting since the beginning."),
            ["i've been waiting since the beginning."]
        );
        assert_eq!(
            fixes("You were away since january."),
            ["You've been away since january."]
        );
    }

    #[test]
    fn a_present_tense_with_since_becomes_the_present_perfect() {
        assert_eq!(
            fixes("i am learning english since last year"),
            ["i've been learning english since last year"]
        );
        assert_eq!(
            fixes("he is working here since 2020"),
            ["he's been working here since 2020"]
        );
        assert_eq!(
            fixes("we are waiting since the beginning"),
            ["we've been waiting since the beginning"]
        );
        assert_eq!(
            fixes("i live here since 2020"),
            ["i've lived here since 2020"]
        );
        assert_eq!(
            fixes("they work at the shop since 2019"),
            ["they've worked at the shop since 2019"]
        );
        assert_eq!(
            fixes("i know her since childhood"),
            ["i've known her since childhood"]
        );
    }

    #[test]
    fn a_singular_noun_takes_has() {
        assert_eq!(
            fixes("my sister work in a hospital since 2019"),
            ["my sister has worked in a hospital since 2019"]
        );
        assert_eq!(
            fixes("my brother lives here since 2019"),
            ["my brother has lived here since 2019"]
        );
        assert_eq!(
            fixes("my mom teaches there since 2018"),
            ["my mom has taught there since 2018"]
        );
    }

    #[test]
    fn causal_since_and_other_tenses_stay_alone() {
        allows("I was tired since I didn't sleep.");
        allows("I was there since it was raining.");
        allows("I have been a user since 2025.");
        allows("I was a user since, honestly, forever.");
        allows("I was happy and since then I kept going.");
        allows("I was there since the meeting ended.");
        allows("It was raining when I arrived.");
        allows("I am a user since 2025.");
        allows("i am a developer since 2025.");
        allows("I was tired since yesterday was a hard day.");
        assert_eq!(
            fixes("I was tired since yesterday."),
            ["I've been tired since yesterday."]
        );
    }

    #[test]
    fn a_ranking_before_since_compares_instead_of_lasting() {
        allows("It was the first time since 2019.");
        allows("It was my first time since 2019.");
        allows("It was the best day since last year.");
        allows("It was the only time since then.");
        allows("It was the last time since then.");
        allows("That was the first release since the rewrite.");
        allows("It was the third outage since spring.");
    }

    #[test]
    fn ordinary_casual_sentences_stay_alone() {
        allows("I was tired yesterday.");
        allows("I have been here since 2019.");
        allows("I was there when it happened.");
        allows("It was fun.");
        allows("Since then, I have moved on.");
        allows("We were late because it rained.");
        allows("Since I was a kid, I have loved it.");
        allows("He was born in 2019.");
        allows("It was a long time since we talked.");
        allows("I was not ready since it was late.");
        allows("It was the first time I had been there since 2019.");
        allows("I was a teacher for ten years.");
        allows("It was only then that I understood.");
    }

    #[test]
    fn moves_a_frequency_or_negation_adverb_before_been() {
        assert_eq!(
            fixes("I was always a big fan since the first album."),
            ["I've always been a big fan since the first album."]
        );
        assert_eq!(
            fixes("I was never there since then."),
            ["I've never been there since then."]
        );
        assert_eq!(
            fixes("I was not feeling well since Monday."),
            ["I haven't been feeling well since Monday."]
        );
        assert_eq!(
            fixes("We were both there since the beginning."),
            ["We've both been there since the beginning."]
        );
        assert_eq!(
            fixes("She was always late since 2019."),
            ["She's always been late since 2019."]
        );
        assert_eq!(
            fixes("I am not working here since 2020"),
            ["I haven't been working here since 2020"]
        );
        assert_eq!(
            fixes("I was really happy since last week."),
            ["I've been really happy since last week."]
        );
    }
}
