use mend_core::settings::{self, Settings};
use mend_core::{Checker, FixMode, Format, Issue, Options, user_words};

use crate::controller::Attempt;
use crate::worker::{Input, Rules};

pub struct PlatformInput;

impl Input for PlatformInput {
    type Held = mend_input::Selection;

    fn capture(&mut self) -> Result<(String, Self::Held), String> {
        let selection = mend_input::capture().map_err(reason)?;
        let text = selection.text.clone();
        Ok((text, selection))
    }

    fn replace(&mut self, held: Self::Held, text: &str) -> Result<(), String> {
        mend_input::replace(held, text).map_err(reason)
    }

    fn cancel(&mut self, held: Self::Held) {
        let _ = mend_input::cancel(held);
    }
}

fn reason(error: mend_input::Error) -> String {
    match error {
        mend_input::Error::NothingSelected => "Select some text first".to_string(),
        other => other.to_string(),
    }
}

pub struct HarperRules {
    checker: Checker,
    options: Options,
}

impl HarperRules {
    pub fn new() -> Self {
        HarperRules::with(saved_options())
    }

    fn with(options: Options) -> Self {
        HarperRules {
            checker: Checker::with_options(options.clone()),
            options,
        }
    }

    fn rebuild(&mut self, options: Options) {
        self.checker = Checker::with_options(options.clone());
        self.options = options;
    }
}

pub fn saved_settings() -> Settings {
    settings::default_path()
        .and_then(|path| settings::load(&path).ok())
        .unwrap_or_default()
}

pub fn saved_options() -> Options {
    let words = user_words::default_path()
        .and_then(|path| user_words::load(&path).ok())
        .unwrap_or_default();
    saved_settings().options(words)
}

impl Default for HarperRules {
    fn default() -> Self {
        HarperRules::new()
    }
}

impl Rules for HarperRules {
    fn check(&mut self, text: &str) -> Vec<Issue> {
        self.checker.check(text, Format::Plain)
    }

    fn add_word(&mut self, word: &str) -> Result<(), String> {
        let Some(path) = user_words::default_path() else {
            return Err("Could not find your words file".to_string());
        };
        user_words::add(&path, word).map_err(|error| error.to_string())?;
        let mut options = self.options.clone();
        options.words = user_words::load(&path).unwrap_or_default();
        self.rebuild(options);
        Ok(())
    }

    fn attempt(&mut self, text: &str) -> Attempt {
        let fixed = self
            .checker
            .fix(text, Format::Plain, FixMode::FirstSuggestion);
        Attempt {
            input: text.to_string(),
            fixed: fixed.text,
            changes: fixed.applied.len(),
        }
    }

    fn reconfigure(&mut self, options: Options) {
        if options != self.options {
            self.rebuild(options);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checker_flags_a_misspelled_word() {
        let mut rules = HarperRules {
            checker: Checker::new(),
            options: Options::default(),
        };
        let issues = rules.check("I apreciate your patience.");
        assert!(
            issues.iter().any(|issue| issue.kind.is_spelling()),
            "{issues:?}"
        );
    }

    #[test]
    fn an_attempt_fixes_age_with_a_casual_trailer() {
        let mut rules = HarperRules::with(Options::default());
        for (input, wanted) in [
            ("I have 25 years old LOL", "I am 25 years old LOL"),
            ("I have 25 years lol", "I am 25 years old lol"),
        ] {
            assert_eq!(rules.attempt(input).fixed, wanted, "{input}");
        }
    }

    #[test]
    fn an_attempt_applies_every_first_suggestion() {
        let mut rules = HarperRules::with(Options::default());
        let attempt = rules.attempt("I have 25 years.");
        assert_ne!(attempt.fixed, attempt.input);
        assert!(attempt.changes >= 1);
        assert_eq!(attempt.input, "I have 25 years.");
    }

    #[test]
    fn a_reconfigure_keeps_the_words_it_is_given() {
        let mut rules = HarperRules::with(Options::default());
        assert!(
            rules
                .check("Pedrinho arrived.")
                .iter()
                .any(|issue| issue.kind.is_spelling())
        );
        rules.reconfigure(Options {
            words: vec!["Pedrinho".to_string()],
            ..Options::default()
        });
        assert!(rules.check("Pedrinho arrived.").is_empty());
    }
}
