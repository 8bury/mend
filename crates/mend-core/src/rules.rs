use harper_core::linting::{LintGroup, Linter};
use harper_core::weirpack::{Weirpack, WeirpackManifest};

mod go_to_home;
mod have_years;
mod phrase;
mod yesterday_i_go;

const WEIR_RULES: &[(&str, &str)] = &[
    ("BrDiscussAbout", include_str!("../rules/BrDiscussAbout.weir")),
    ("BrExplainMe", include_str!("../rules/BrExplainMe.weir")),
    ("BrHaveADoubt", include_str!("../rules/BrHaveADoubt.weir")),
    ("BrInTheWeekend", include_str!("../rules/BrInTheWeekend.weir")),
    ("BrMarriedWith", include_str!("../rules/BrMarriedWith.weir")),
    ("BrSearchAJob", include_str!("../rules/BrSearchAJob.weir")),
    ("BrUtil", include_str!("../rules/BrUtil.weir")),
];

fn weirpack() -> Weirpack {
    let mut pack = Weirpack::new(WeirpackManifest::new());
    for (name, rule) in WEIR_RULES {
        pack.add_rule(*name, *rule);
    }
    pack
}

fn enable(group: &mut LintGroup, name: &'static str, linter: impl Linter + 'static) {
    assert!(group.add(name, linter), "{name} is already in the pack");
    group.config.set_rule_enabled(name, true);
}

pub fn pack() -> LintGroup {
    let mut group = weirpack()
        .to_lint_group()
        .expect("the Brazilian English Weir rules compile");
    for (name, linter) in phrase::rules() {
        enable(&mut group, name, linter);
    }
    enable(&mut group, "BrHaveYears", have_years::HaveYears);
    enable(&mut group, "BrYesterdayIGo", yesterday_i_go::YesterdayIGo);
    enable(&mut group, "BrGoToHome", go_to_home::GoToHome);
    group
}

#[cfg(test)]
pub(crate) mod support {
    use harper_core::Document;
    use harper_core::linting::Linter;

    pub fn fixes(linter: &mut impl Linter, text: &str) -> Vec<String> {
        let document = Document::new_plain_english_curated(text);
        let source = document.get_source();
        linter
            .lint(&document)
            .iter()
            .map(|lint| {
                let mut chars = source.to_vec();
                lint.suggestions[0].apply(lint.span, &mut chars);
                chars.iter().collect()
            })
            .collect()
    }

    pub fn lint_count(linter: &mut impl Linter, text: &str) -> usize {
        let document = Document::new_plain_english_curated(text);
        linter.lint(&document).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Checker, Format};

    #[test]
    fn every_weir_rule_passes_its_own_tests() {
        let failures = weirpack().run_tests().expect("the Weir rules compile");
        let listed: Vec<String> = failures
            .iter()
            .flat_map(|(rule, results)| {
                results
                    .iter()
                    .map(move |r| format!("{rule}: expected {:?}, got {:?}", r.expected, r.got))
            })
            .collect();
        assert!(listed.is_empty(), "{}", listed.join("\n"));
    }

    #[test]
    fn the_pack_is_complete() {
        let group = pack();
        let mut names: Vec<&str> = group.iter_keys().collect();
        names.sort();
        assert_eq!(names.len(), 18, "{names:#?}");
        assert!(names.iter().all(|name| name.starts_with("Br")), "{names:#?}");
    }

    fn first_fix(text: &str) -> (String, Vec<String>) {
        let mut checker = Checker::new();
        let issues = checker.check(text, Format::Plain);
        let issue = issues
            .first()
            .unwrap_or_else(|| panic!("no issue in {text:?}"));
        assert!(issue.kind.name() != "Style", "{issues:#?}");
        (issue.original.clone(), issue.replacements.clone())
    }

    #[test]
    fn flags_age_with_to_be() {
        let (original, replacements) = first_fix("I have 25 years and I work with software.");
        assert_eq!(original, "I have 25 years");
        assert_eq!(replacements[0], "I am 25 years old");
    }

    #[test]
    fn flags_people_is() {
        let (original, replacements) = first_fix("The people is very excited.");
        assert_eq!(original, "is");
        assert_eq!(replacements[0], "are");
    }

    #[test]
    fn flags_make_a_question() {
        let (original, replacements) = first_fix("Can I make a question?");
        assert_eq!(original, "make");
        assert_eq!(replacements[0], "ask");
    }

    #[test]
    fn flags_search_a_job() {
        let (original, replacements) = first_fix("I am searching a job in backend.");
        assert_eq!(original, " ");
        assert_eq!(replacements[0], " for ");
    }

    #[test]
    fn flags_everybody_are() {
        let (original, replacements) = first_fix("Everybody are using AI now.");
        assert_eq!(original, "are");
        assert_eq!(replacements[0], "is");
    }

    #[test]
    fn flags_util_adjective() {
        let (original, replacements) = first_fix("This feature is very util.");
        assert_eq!(original, "util");
        assert_eq!(replacements[0], "useful");
    }

    #[test]
    fn flags_yesterday_with_present_tense() {
        let (original, replacements) = first_fix("Yesterday I go to the conference.");
        assert_eq!(original, "go");
        assert_eq!(replacements[0], "went");
    }
}
