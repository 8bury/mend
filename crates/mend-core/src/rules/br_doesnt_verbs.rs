use harper_core::linting::{Lint, LintKind, Linter, Suggestion};
use harper_core::spell::{Dictionary, FstDictionary};
use harper_core::{Document, Token, TokenStringExt};

pub struct DoesntVerbs;

const NEGATIONS: &[&str] = &["doesn't", "doesnt", "didn't", "didnt", "don't", "dont"];
const AUXILIARIES: &[&str] = &["does", "did", "do"];

fn text(token: &Token, source: &[char]) -> String {
    token
        .get_str(source)
        .to_lowercase()
        .replace('\u{2019}', "'")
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

fn is_verb_lemma(word: &str) -> bool {
    FstDictionary::curated()
        .get_word_metadata_str(word)
        .is_some_and(|metadata| metadata.is_verb_lemma())
}

fn base_form(word: &str) -> Option<String> {
    let lower = word.to_lowercase();
    let irregular = match lower.as_str() {
        "has" => Some("have"),
        "does" => Some("do"),
        _ => None,
    };
    if let Some(base) = irregular {
        return is_verb_lemma(base).then(|| base.to_owned());
    }
    let mut candidates: Vec<String> = Vec::new();
    if let Some(stem) = lower.strip_suffix("ies") {
        candidates.push(format!("{stem}y"));
    }
    if let Some(stem) = lower.strip_suffix("es") {
        candidates.push(stem.to_owned());
    }
    if let Some(stem) = lower.strip_suffix('s') {
        candidates.push(stem.to_owned());
    }
    candidates
        .into_iter()
        .find(|candidate| is_verb_lemma(candidate))
}

fn all_caps(original: &str) -> bool {
    let mut seen = false;
    for letter in original.chars().filter(|c| c.is_alphabetic()) {
        seen = true;
        if letter.is_lowercase() {
            return false;
        }
    }
    seen
}

fn keeps_case(original: &str, replacement: &str) -> String {
    if all_caps(original) {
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

fn negation_end(tokens: &[Token], source: &[char], index: usize) -> Option<(usize, usize)> {
    let word = text(&tokens[index], source);
    if NEGATIONS.contains(&word.as_str()) {
        return Some((index, index));
    }
    if !AUXILIARIES.contains(&word.as_str()) {
        return None;
    }
    let not = next_word(tokens, index)?;
    if text(&tokens[not], source) == "not" {
        Some((index, not))
    } else {
        None
    }
}

impl Linter for DoesntVerbs {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let source = document.get_source();
        let mut lints = Vec::new();
        for sentence in document.get_tokens().iter_sentences() {
            for index in 0..sentence.len() {
                if !sentence[index].kind.is_word() {
                    continue;
                }
                let Some((negation_start, negation)) = negation_end(sentence, source, index) else {
                    continue;
                };
                let Some(verb) = next_word(sentence, negation) else {
                    continue;
                };
                if !sentence[verb]
                    .kind
                    .is_verb_third_person_singular_present_form()
                {
                    continue;
                }
                let word = sentence[verb].get_str(source);
                let Some(base) = base_form(&word) else {
                    continue;
                };
                if base == word.to_lowercase() {
                    continue;
                }
                let negator = if negation_start == negation {
                    text(&sentence[negation], source)
                } else {
                    format!(
                        "{} {}",
                        text(&sentence[negation_start], source),
                        text(&sentence[negation], source)
                    )
                };
                lints.push(Lint {
                    span: sentence[verb].span,
                    lint_kind: LintKind::Grammar,
                    suggestions: vec![Suggestion::ReplaceWith(
                        keeps_case(&word, &base).chars().collect(),
                    )],
                    message: format!("after `{negator}`, use the base verb `{base}`."),
                    ..Default::default()
                });
            }
        }
        lints
    }

    fn description(&self) -> &str {
        "Flags an `-s` verb after a negated `do`: `it doesn't know`, `doesn't have`."
    }
}

#[cfg(test)]
mod tests {
    use super::DoesntVerbs;
    use crate::rules::support;

    fn fixes(text: &str) -> Vec<String> {
        support::fixes(&mut DoesntVerbs, text)
    }

    fn allows(text: &str) {
        assert_eq!(
            support::lint_count(&mut DoesntVerbs, text),
            0,
            "DoesntVerbs fired on {text:?}"
        );
    }

    fn messages(text: &str) -> Vec<String> {
        use harper_core::Document;
        use harper_core::linting::Linter;
        let document = Document::new_plain_english_curated(text);
        let mut linter = DoesntVerbs;
        linter
            .lint(&document)
            .into_iter()
            .map(|lint| lint.message)
            .collect()
    }

    #[test]
    fn drops_the_s_after_a_negated_do() {
        assert_eq!(fixes("it doesn't knows how"), ["it doesn't know how"]);
        assert_eq!(fixes("she does not works here"), ["she does not work here"]);
        assert_eq!(fixes("he didn't likes it"), ["he didn't like it"]);
        assert_eq!(fixes("they did not wants it"), ["they did not want it"]);
        assert_eq!(fixes("i don't needs that"), ["i don't need that"]);
        assert_eq!(fixes("we do not gets it"), ["we do not get it"]);
        assert_eq!(fixes("it doesnt seems right"), ["it doesnt seem right"]);
        assert_eq!(fixes("she didnt watches it"), ["she didnt watch it"]);
        assert_eq!(fixes("i dont tries that"), ["i dont try that"]);
    }

    #[test]
    fn has_and_does_become_have_and_do() {
        assert_eq!(fixes("it doesn't has time"), ["it doesn't have time"]);
        assert_eq!(fixes("it doesn't does that"), ["it doesn't do that"]);
        assert_eq!(fixes("she dont has it"), ["she dont have it"]);
    }

    #[test]
    fn keeps_the_capital() {
        assert_eq!(fixes("Doesn't knows how"), ["Doesn't know how"]);
    }

    #[test]
    fn keeps_the_shouted_case() {
        assert_eq!(
            fixes("SHE DOES NOT WANTS TO GO"),
            ["SHE DOES NOT WANT TO GO"]
        );
        assert_eq!(fixes("IT DOESNT SEEMS RIGHT"), ["IT DOESNT SEEM RIGHT"]);
    }

    #[test]
    fn the_message_names_the_negation() {
        assert_eq!(
            messages("she does not wants to go"),
            ["after `does not`, use the base verb `want`."]
        );
        assert_eq!(
            messages("they did not likes it"),
            ["after `did not`, use the base verb `like`."]
        );
        assert_eq!(
            messages("she didn't likes it"),
            ["after `didn't`, use the base verb `like`."]
        );
        assert_eq!(
            messages("it doesn't knows how"),
            ["after `doesn't`, use the base verb `know`."]
        );
    }

    #[test]
    fn a_curly_apostrophe_counts_too() {
        assert_eq!(
            fixes("it doesn\u{2019}t knows how"),
            ["it doesn\u{2019}t know how"]
        );
        assert_eq!(
            fixes("they didn\u{2019}t likes it"),
            ["they didn\u{2019}t like it"]
        );
        assert_eq!(
            fixes("he doesn\u{2019}t has time"),
            ["he doesn\u{2019}t have time"]
        );
        assert_eq!(
            messages("she doesn\u{2019}t wants to go"),
            ["after `doesn't`, use the base verb `want`."]
        );
    }

    #[test]
    fn leaves_other_words_alone() {
        allows("doesn't always work");
        allows("doesn't this work");
        allows("don't panic");
        allows("doesn't seem right");
        allows("didn't news about it");
        allows("it doesn't know");
        allows("does not matter");
        allows("do not stop");
    }

    #[test]
    fn a_copula_after_the_negation_is_not_the_pattern() {
        allows("lol if u dont want to listen just dont is not that hard");
        allows("it doesn't is here");
        allows("she dont is tired");
        allows("they didn't is ready");
    }

    #[test]
    fn a_bare_auxiliary_needs_the_not() {
        allows("she does knows");
        allows("he did likes it");
    }
}
