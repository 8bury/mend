use harper_core::linting::{LintGroup, Linter};
use harper_core::weirpack::{Weirpack, WeirpackManifest};

mod br_doesnt_verbs;
mod br_dropped_subject;
mod br_focus_in;
mod br_he_dont;
mod br_how_adj_is;
mod br_how_is_called;
mod br_in_at_place;
mod br_in_my_laptop;
mod br_plural_seems;
mod br_so_much_people;
mod br_suggest_me;
mod br_thinking_in;
mod br_third_person_s;
mod br_waiting_you;
mod br_was_since;
mod go_to_home;
mod have_years;
mod phrase;
mod yesterday_i_go;

const WEIR_RULES: &[(&str, &str)] = &[
    (
        "BrAtTheFirstMonths",
        include_str!("../rules/BrAtTheFirstMonths.weir"),
    ),
    (
        "BrDiscussAbout",
        include_str!("../rules/BrDiscussAbout.weir"),
    ),
    ("BrExplainMe", include_str!("../rules/BrExplainMe.weir")),
    ("BrGoInEvent", include_str!("../rules/BrGoInEvent.weir")),
    ("BrHaveADoubt", include_str!("../rules/BrHaveADoubt.weir")),
    (
        "BrHelpInNothing",
        include_str!("../rules/BrHelpInNothing.weir"),
    ),
    (
        "BrInTheInternet",
        include_str!("../rules/BrInTheInternet.weir"),
    ),
    (
        "BrInTheWeekend",
        include_str!("../rules/BrInTheWeekend.weir"),
    ),
    ("BrLetsUse", include_str!("../rules/BrLetsUse.weir")),
    ("BrMarriedWith", include_str!("../rules/BrMarriedWith.weir")),
    (
        "BrPrepareToTheLaunch",
        include_str!("../rules/BrPrepareToTheLaunch.weir"),
    ),
    ("BrSearchAJob", include_str!("../rules/BrSearchAJob.weir")),
    (
        "BrSpendMoneyWith",
        include_str!("../rules/BrSpendMoneyWith.weir"),
    ),
    ("BrUtil", include_str!("../rules/BrUtil.weir")),
];

fn normalize(source: &str) -> String {
    source.replace('\r', "")
}

fn weirpack() -> Weirpack {
    let mut pack = Weirpack::new(WeirpackManifest::new());
    for (name, rule) in WEIR_RULES {
        pack.add_rule(*name, normalize(rule));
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
    enable(
        &mut group,
        "BrThirdPersonS",
        br_third_person_s::ThirdPersonS,
    );
    enable(&mut group, "BrDoesntVerbs", br_doesnt_verbs::DoesntVerbs);
    enable(&mut group, "BrPluralSeems", br_plural_seems::PluralSeems);
    enable(
        &mut group,
        "BrDroppedSubject",
        br_dropped_subject::DroppedSubject,
    );
    enable(
        &mut group,
        "BrSoMuchPeople",
        br_so_much_people::SoMuchPeople,
    );
    enable(&mut group, "BrFocusIn", br_focus_in::FocusIn);
    enable(&mut group, "BrInMyLaptop", br_in_my_laptop::InMyLaptop);
    enable(&mut group, "BrWasSince", br_was_since::WasSince);
    enable(&mut group, "BrHowAdjIs", br_how_adj_is::HowAdjIs);
    enable(&mut group, "BrHowIsCalled", br_how_is_called::HowIsCalled);
    enable(&mut group, "BrSuggestMe", br_suggest_me::SuggestMe);
    enable(&mut group, "BrHeDont", br_he_dont::HeDont);
    enable(&mut group, "BrThinkingIn", br_thinking_in::ThinkingIn);
    enable(&mut group, "BrInAtPlace", br_in_at_place::InAtPlace);
    enable(&mut group, "BrWaitingYou", br_waiting_you::WaitingYou);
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
    use crate::{Checker, FixMode, Format};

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
    fn the_rule_pack_compiles_from_crlf_sources() {
        let mut pack = Weirpack::new(WeirpackManifest::new());
        for (name, rule) in WEIR_RULES {
            assert!(!rule.contains('\r'), "{name} has a carriage return");
            pack.add_rule(*name, normalize(&rule.replace('\n', "\r\n")));
        }
        let compiled = pack.to_lint_group();
        assert!(compiled.is_ok(), "{:?}", compiled.err());
    }

    #[test]
    fn the_pack_is_complete() {
        let group = pack();
        let mut names: Vec<&str> = group.iter_keys().collect();
        names.sort();
        assert!(
            names.iter().all(|name| name.starts_with("Br")),
            "{names:#?}"
        );
        for (name, _) in WEIR_RULES {
            assert!(names.contains(name), "{name} is missing from the pack");
        }
    }

    #[test]
    fn every_weir_file_is_loaded() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/rules");
        let mut on_disk: Vec<String> = std::fs::read_dir(dir)
            .expect("the rules directory is readable")
            .map(|entry| entry.expect("a readable entry").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "weir"))
            .map(|path| {
                path.file_stem()
                    .expect("a rule file has a stem")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        on_disk.sort();
        let mut loaded: Vec<String> = WEIR_RULES
            .iter()
            .map(|(name, _)| name.to_string())
            .collect();
        loaded.sort();
        assert_eq!(
            on_disk, loaded,
            "every file in rules/ must be in WEIR_RULES"
        );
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

    fn fixed(text: &str) -> String {
        Checker::new().fix(text, Format::Plain, FixMode::Safe).text
    }

    fn left_alone(text: &str) {
        let fixed = Checker::new().fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, text, "{:#?}", fixed.applied);
    }

    #[test]
    fn odd_inputs_keep_their_ranges_inside_the_text() {
        let long = "is not that hard, the people is here ".repeat(120);
        for text in [
            String::new(),
            " ".to_owned(),
            "\n\n".to_owned(),
            "...".to_owned(),
            "\u{1f642}".to_owned(),
            "\u{1f642} is not that hard".to_owned(),
            "lol\r\nis not that hard\r\n".to_owned(),
            "the people is happy\r\nand everybody are here\r\n".to_owned(),
            "não é util assim".to_owned(),
            long,
        ] {
            let mut checker = Checker::new();
            for issue in checker.check(&text, Format::Plain) {
                assert!(
                    issue.range.start <= issue.range.end && issue.range.end <= text.len(),
                    "{:?} in {text:?}",
                    issue.range
                );
                assert!(text.is_char_boundary(issue.range.start), "{text:?}");
                assert!(text.is_char_boundary(issue.range.end), "{text:?}");
            }
            checker.fix(&text, Format::Plain, FixMode::Safe);
        }
    }

    #[test]
    fn keeps_at_when_a_verb_governs_the_phrase() {
        left_alone("I'm looking at the last 6 months of data.");
        left_alone("Let's look at the first 3 months of the report.");
        left_alone("We looked at the first days of footage.");
        left_alone("She stared at the last weeks of the term.");
        assert_eq!(
            fixed("We lost our way at the first month."),
            "We lost our way in the first month."
        );
    }

    #[test]
    fn keeps_at_the_first_day_alone() {
        left_alone("It happened at the first day of the trial.");
        assert_eq!(
            fixed("We shipped it at the first week of the quarter."),
            "We shipped it in the first week of the quarter."
        );
    }

    #[test]
    fn keeps_for_out_of_a_searched_place() {
        left_alone("Police searched a house in Manchester.");
        left_alone("We searched a flat for the missing keys.");
        left_alone("He looked the flat up online.");
        assert_eq!(
            fixed("She is looking a new position."),
            "She is looking for a new position."
        );
    }

    #[test]
    fn keeps_in_out_of_a_weekend_compound() {
        left_alone("Revenue drops in the weekend hours.");
        left_alone("In the weekend edition of the paper, they covered it.");
        left_alone("There was a crash in the weekend traffic.");
        assert_eq!(
            fixed("I will rest in the weekend."),
            "I will rest on the weekend."
        );
    }

    #[test]
    fn keeps_goes_in_for_belongs_in() {
        left_alone("This sprite goes in the game.");
        left_alone("The screenshot goes in the show notes.");
        assert_eq!(
            fixed("i go in an event, collect some and then choose the best ones"),
            "i go to an event, collect some and then choose the best ones"
        );
    }

    #[test]
    fn flags_married_with_a_pronoun() {
        assert_eq!(
            fixed("I am married with her for 5 years."),
            "I am married to her for 5 years."
        );
        assert_eq!(
            fixed("She got married with him last year."),
            "She got married to him last year."
        );
        left_alone("She is married with her family in Brazil.");
    }

    #[test]
    fn flags_explain_me_with_a_wider_object() {
        assert_eq!(
            fixed("She explained me everything about the deploy."),
            "She explained to me everything about the deploy."
        );
        assert_eq!(fixed("Can you explain me?"), "Can you explain to me?");
    }

    #[test]
    fn keeps_a_code_name_out_of_the_util_rule() {
        left_alone("The module is Util.");
        left_alone("This is util code.");
        assert_eq!(fixed("Is this API util?"), "Is this API useful?");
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

    #[test]
    fn flags_the_missing_s_after_a_third_person_subject() {
        let (original, replacements) = first_fix("this give me hope");
        assert_eq!(original, "give");
        assert_eq!(replacements[0], "gives");
    }

    #[test]
    fn fixes_a_third_person_verb_in_a_whole_sentence() {
        let text = "which is kinda sad bc this show how unequal it is";
        let fixed = Checker::new().fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(
            fixed.text,
            "which is kinda sad bc this shows how unequal it is"
        );
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }

    #[test]
    fn fixes_the_extra_s_after_a_negated_do() {
        let fixed = Checker::new().fix("it doesn't knows how", Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "it doesn't know how");
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }

    #[test]
    fn fixes_a_plural_subject_with_a_singular_verb() {
        let fixed = Checker::new().fix("the limits seems low", Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "the limits seem low");
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }

    #[test]
    fn fixes_a_clause_that_dropped_its_subject() {
        let text = "or just finish the passes in 1 month lol is not that hard tbh";
        let fixed = Checker::new().fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(
            fixed.text,
            "or just finish the passes in 1 month lol it's not that hard tbh"
        );
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }

    #[test]
    fn fixes_much_before_a_plural_noun() {
        let text = "there's so much people that could help build it";
        let fixed = Checker::new().fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(
            fixed.text,
            "there's so many people that could help build it"
        );
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }

    #[test]
    fn fixes_focus_in() {
        let text = "i really need to focus in my academic career";
        let fixed = Checker::new().fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "i really need to focus on my academic career");
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }

    #[test]
    fn fixes_going_in_an_event() {
        let text = "i go in an event, collect some and then choose the best ones";
        let fixed = Checker::new().fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(
            fixed.text,
            "i go to an event, collect some and then choose the best ones"
        );
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }

    #[test]
    fn fixes_content_shown_in_a_device() {
        let text = "choose the best ones to display in my laptop";
        let fixed = Checker::new().fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "choose the best ones to display on my laptop");
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }

    #[test]
    fn fixes_at_the_first_months() {
        let text = "it should appear as one of the collateral symptoms at the first 6 months";
        let fixed = Checker::new().fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(
            fixed.text,
            "it should appear as one of the collateral symptoms in the first 6 months"
        );
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }

    #[test]
    fn fixes_was_with_since() {
        let text = "I was a claude code user since the end of 2025.";
        let fixed = Checker::new().fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(
            fixed.text,
            "I've been a claude code user since the end of 2025."
        );
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }

    #[test]
    fn fixes_the_portuguese_order_of_an_indirect_question() {
        let text = "i want to see how good is our design";
        let fixed = Checker::new().fix(text, Format::Plain, FixMode::Safe);
        assert_eq!(fixed.text, "i want to see how good our design is");
        assert_eq!(fixed.applied.len(), 1, "{:#?}", fixed.applied);
    }
}
