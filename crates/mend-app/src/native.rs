use mend_core::{Checker, Format, Issue, Options, user_words};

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
}

impl HarperRules {
    pub fn new() -> Self {
        HarperRules { checker: Checker::with_options(Options { words: words(), ..Options::default() }) }
    }
}

fn words() -> Vec<String> {
    user_words::default_path().and_then(|path| user_words::load(&path).ok()).unwrap_or_default()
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
        self.checker = Checker::with_options(Options { words: words(), ..Options::default() });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checker_flags_a_misspelled_word() {
        let mut rules = HarperRules { checker: Checker::new() };
        let issues = rules.check("I apreciate your patience.");
        assert!(issues.iter().any(|issue| issue.kind.is_spelling()), "{issues:?}");
    }
}
