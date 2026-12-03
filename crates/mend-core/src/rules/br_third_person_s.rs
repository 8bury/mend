use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::spell::{Dictionary, FstDictionary};
use harper_core::{Document, Token, TokenStringExt};

pub struct ThirdPersonS;

const SUBJECTS: &[&str] = &["this", "it", "he", "she"];
const BLOCKERS: &[&str] = &[
    "do", "does", "did", "done", "doing", "can", "could", "will", "would", "should", "shall",
    "may", "might", "must", "to", "let", "lets", "letting", "make", "makes", "made", "making",
    "help", "helps", "helped", "helping", "see", "sees", "saw", "seen", "seeing", "watch",
    "watches", "watched", "watching", "hear", "hears", "heard", "hearing", "feel", "feels", "felt",
    "feeling", "have", "has", "had", "having", "get", "gets", "got", "gotten", "getting", "is",
    "are", "am", "was", "were", "be", "been", "being",
];
const OBJECT_PRONOUNS: &[&str] = &["me", "you", "him", "her", "us", "them", "it"];
const PARTICLES: &[&str] = &[
    "away", "up", "out", "back", "off", "down", "about", "around", "along", "through", "over",
];
const COORDINATORS: &[&str] = &["and", "but", "nor", "or", "plus", "vs", "yet"];
const CLAUSE_OPENERS: &[&str] = &[
    "because", "how", "if", "that", "what", "when", "where", "whether", "which", "who", "why",
];
const INVARIANT_PAST: &[&str] = &[
    "bet", "burst", "cast", "rid", "shed", "split", "thrust", "upset",
];
const SUBJECT_DETERMINERS: &[&str] = &[
    "all", "any", "both", "each", "every", "her", "his", "its", "my", "no", "our", "some", "the",
    "their", "these", "those", "your",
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

fn previous_non_space(tokens: &[Token], index: usize) -> Option<usize> {
    let mut cursor = index;
    while cursor > 0 {
        cursor -= 1;
        if tokens[cursor].kind.is_whitespace() {
            continue;
        }
        return Some(cursor);
    }
    None
}

fn blocked_before(tokens: &[Token], source: &[char], index: usize) -> bool {
    let Some(previous) = previous_non_space(tokens, index) else {
        return false;
    };
    let kind = &tokens[previous].kind;
    if kind.is_word() {
        let word = text(&tokens[previous], source);
        return kind.is_preposition() || BLOCKERS.contains(&word.as_str());
    }
    false
}

fn is_base_verb(token: &Token, source: &[char]) -> bool {
    if !token.kind.is_verb()
        || !token.kind.is_verb_lemma()
        || token.kind.is_auxiliary_verb()
        || token.kind.is_adverb()
    {
        return false;
    }
    if token.kind.is_verb_simple_past_form() {
        return false;
    }
    !INVARIANT_PAST.contains(&text(token, source).as_str())
}

fn ends_with_consonant_y(word: &str) -> bool {
    let mut chars = word.chars().rev();
    if chars.next() != Some('y') {
        return false;
    }
    chars.next().is_some_and(|c| !"aeiou".contains(c))
}

fn third_person(word: &str) -> String {
    let lower = word.to_lowercase();
    match lower.as_str() {
        "have" => "has".to_owned(),
        "be" => "is".to_owned(),
        "do" => "does".to_owned(),
        _ if lower.ends_with("ch")
            || lower.ends_with("sh")
            || lower.ends_with('s')
            || lower.ends_with('x')
            || lower.ends_with('z')
            || lower.ends_with('o') =>
        {
            format!("{lower}es")
        }
        _ if ends_with_consonant_y(&lower) => format!("{}ies", &lower[..lower.len() - 1]),
        _ => format!("{lower}s"),
    }
}

fn is_third_person(word: &str) -> bool {
    FstDictionary::curated()
        .get_word_metadata_str(word)
        .is_some_and(|metadata| metadata.is_verb_third_person_singular_present_form())
}

fn keeps_case(original: &str, replacement: &str) -> String {
    if original.chars().all(|character| !character.is_lowercase()) {
        return replacement.to_uppercase();
    }
    let capitalized = original.chars().next().is_some_and(char::is_uppercase);
    if !capitalized {
        return replacement.to_owned();
    }
    let mut chars = replacement.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn modifies_a_verb(tokens: &[Token], index: usize) -> bool {
    next_word(tokens, index).is_some_and(|next| tokens[next].kind.is_verb())
}

fn follows_a_finite_verb(tokens: &[Token], index: usize) -> bool {
    let Some(previous) = previous_non_space(tokens, index) else {
        return false;
    };
    let kind = &tokens[previous].kind;
    kind.is_verb() && !kind.is_verb_progressive_form()
}

fn this_reads_as_a_subject(tokens: &[Token], source: &[char], verb: usize) -> bool {
    let Some(after) = next_word(tokens, verb) else {
        return false;
    };
    let word = text(&tokens[after], source);
    if PARTICLES.contains(&word.as_str()) || COORDINATORS.contains(&word.as_str()) {
        return false;
    }
    if OBJECT_PRONOUNS.contains(&word.as_str()) {
        return true;
    }
    let kind = &tokens[after].kind;
    if kind.is_adverb() && modifies_a_verb(tokens, after) {
        return false;
    }
    if kind.is_verb() {
        return false;
    }
    CLAUSE_OPENERS.contains(&word.as_str())
        || SUBJECT_DETERMINERS.contains(&word.as_str())
        || kind.is_conjunction()
        || kind.is_adjective()
}

impl Linter for ThirdPersonS {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() {
                    continue;
                }
                let subject = text(&sentence[index], source);
                if !SUBJECTS.contains(&subject.as_str()) {
                    continue;
                }
                if blocked_before(sentence, source, index) {
                    continue;
                }
                if follows_a_finite_verb(sentence, index) {
                    continue;
                }
                let Some(verb) = next_word(sentence, index) else {
                    continue;
                };
                if !is_base_verb(&sentence[verb], source) {
                    continue;
                }
                if subject == "this"
                    && sentence[verb].kind.is_noun()
                    && !this_reads_as_a_subject(sentence, source, verb)
                {
                    continue;
                }
                let word = sentence[verb].get_str(source);
                let form = third_person(&word);
                if !is_third_person(&form) {
                    continue;
                }
                lints.push(Lint {
                    span: sentence[verb].span,
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::ReplaceWith(
                        keeps_case(&word, &form).chars().collect(),
                    )],
                    message: format!(
                        "A subject like `{}` takes the `-s` form: `{}`.",
                        subject, form
                    ),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags a missing `-s` after `this`, `it`, `he` and `she`: `this gives me hope`."
    }
}

#[cfg(test)]
mod tests {
    use super::ThirdPersonS;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut ThirdPersonS, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut ThirdPersonS, text),
            0,
            "ThirdPersonS fired on {text:?}"
        );
    }

    #[test]
    fn adds_the_s_to_a_third_person_subject() {
        assert_eq!(fixes("this give me hope"), ["this gives me hope"]);
        assert_eq!(
            fixes("which is kinda sad bc this show how unequal it is"),
            ["which is kinda sad bc this shows how unequal it is"]
        );
        assert_eq!(
            fixes("commenting hoping this become true"),
            ["commenting hoping this becomes true"]
        );
        assert_eq!(fixes("she want to go"), ["she wants to go"]);
        assert_eq!(fixes("it make no sense"), ["it makes no sense"]);
    }

    #[test]
    fn conjugates_the_verb_by_its_ending() {
        assert_eq!(fixes("she watch the stream"), ["she watches the stream"]);
        assert_eq!(fixes("he go there"), ["he goes there"]);
        assert_eq!(fixes("it try again"), ["it tries again"]);
        assert_eq!(fixes("it say yes"), ["it says yes"]);
        assert_eq!(fixes("it pass the test"), ["it passes the test"]);
    }

    #[test]
    fn leaves_an_infinitive_or_a_causative_alone() {
        allows("let it go");
        allows("make it work");
        allows("to make this happen");
        allows("does it work");
        allows("did she know");
        allows("can he come");
        allows("will it run");
        allows("would this help");
        allows("i saw it happen");
        allows("help it grow");
        allows("watch it burn");
        allows("had it fixed");
    }

    #[test]
    fn leaves_an_adverb_between_the_subject_and_the_verb_alone() {
        allows("no way he still alive");
        allows("he just left");
        allows("it only works sometimes");
        allows("she also came");
        allows("this even works");
        allows("he well known guy");
    }

    #[test]
    fn leaves_correct_forms_and_other_words_alone() {
        allows("this guy is");
        allows("it is");
        allows("it was");
        allows("this time");
        allows("this one");
        allows("this weekend");
        allows("he and i went");
        allows("this rocks");
        allows("it works");
        allows("if it rains");
        allows("this gives me hope");
    }

    #[test]
    fn a_past_tense_that_looks_like_the_base_form_stays_alone() {
        allows("he cut it in half");
        allows("he put it there");
        allows("she set the table");
        allows("it cost me 20 bucks");
        allows("it hurt a lot");
        allows("he hit the gym");
        allows("she shut the door");
        allows("he read the docs");
        allows("it spread fast");
        allows("he bet on it");
        allows("he cast the vote");
        allows("she burst out laughing");
        allows("he split the bill");
        allows("she shed a tear");
        allows("it upset the whole team");
    }

    #[test]
    fn a_determiner_after_the_verb_names_it() {
        assert_eq!(fixes("this make no sense"), ["this makes no sense"]);
        assert_eq!(
            fixes("this make the difference"),
            ["this makes the difference"]
        );
        assert_eq!(fixes("this make my day"), ["this makes my day"]);
        allows("i really liked this post a lot");
        allows("i loved the photos and this post a lot");
    }

    #[test]
    fn a_bare_base_form_verb_still_takes_the_s() {
        assert_eq!(fixes("he go to work"), ["he goes to work"]);
        assert_eq!(fixes("she make a cake"), ["she makes a cake"]);
        assert_eq!(fixes("it work fine"), ["it works fine"]);
        assert_eq!(fixes("he want more"), ["he wants more"]);
        assert_eq!(fixes("he finish the report"), ["he finishes the report"]);
        assert_eq!(fixes("it break the build"), ["it breaks the build"]);
        assert_eq!(fixes("she love it"), ["she loves it"]);
    }

    #[test]
    fn ordinary_casual_sentences_stay_alone() {
        allows("this is great");
        allows("he has a point");
        allows("she said it works");
        allows("it took a while");
        allows("she went home early");
        allows("this thing works");
        allows("it makes sense");
        allows("it looks good to me");
        allows("she runs a small team");
        allows("he reads a lot");
        allows("it went viral");
        allows("this one is better");
        allows("it just works");
        allows("this all makes sense now");
        allows("she thinks it is wrong");
        allows("it depends on you");
        allows("this bug was reported twice");
        allows("this week i am off");
        allows("this sound is loud");
        allows("he kept it short");
        allows("it hit me yesterday");
        allows("she let it go");
        allows("he made a mistake");
        allows("it made my day");
        allows("he put a lot of work into it");
        allows("it cost a lot of money");
        allows("she cut the meeting short");
        allows("he read the whole doc");
        allows("it hurt more than i expected");
        allows("she set a new record");
        allows("he shut the laptop");
        allows("it spread across teams");
        allows("he bet on himself");
        allows("she cast a wide net");
        allows("he quit smoking");
        allows("he kept it short");
        allows("he made it clear");
        allows("he got it right");
        allows("he got it wrong");
        allows("she left it open");
        allows("he took it slow");
        allows("i will keep it clean");
        allows("he kept it simple");
        allows("this bug and the fix");
    }

    #[test]
    fn leaves_a_determiner_before_a_noun_alone() {
        allows("this design is fine");
        allows("this work takes a while");
        allows("this change breaks the build");
        allows("this post is good");
        allows("this comment says it all");
        allows("this week was long");
    }

    #[test]
    fn an_adverb_after_the_noun_names_the_verb() {
        allows("ngl this update kinda slaps");
        allows("this design really works");
        allows("this build just broke");
        assert_eq!(
            fixes("this show how unequal it is"),
            ["this shows how unequal it is"]
        );
        assert_eq!(fixes("this give me hope"), ["this gives me hope"]);
        assert_eq!(
            fixes("this make me so happy lol"),
            ["this makes me so happy lol"]
        );
        assert_eq!(
            fixes("commenting hoping this become true"),
            ["commenting hoping this becomes true"]
        );
    }

    #[test]
    fn a_coordinating_conjunction_keeps_this_a_determiner() {
        allows("i really liked this talk and the q&a");
        allows("we can use this change and keep the rest");
        allows("this show or that one");
        allows("this design but not the logo");
        allows("this report vs that report");
    }

    #[test]
    fn a_verb_around_the_noun_keeps_this_a_determiner() {
        allows("i really liked this show last night");
        allows("we need this change now");
        allows("i bought this phone used");
        allows("the whole thing this guy said");
        allows("we should ship this work today");
        allows("i loved this design so much");
    }

    #[test]
    fn an_all_caps_verb_keeps_its_case() {
        assert_eq!(fixes("SHE GO HOME"), ["SHE GOES HOME"]);
        assert_eq!(fixes("THIS MAKE ME SO HAPPY"), ["THIS MAKES ME SO HAPPY"]);
    }
}
