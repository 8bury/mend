use std::path::Path;

use mend_core::history::{self, Entry, Snapshot};
use mend_core::settings::{self, Settings};
use mend_core::{Checker, FixMode, Format, Issue, Options, user_words};

use crate::controller::Attempt;
use crate::worker::{Input, Rules};

#[derive(Default)]
pub struct PlatformInput {
    selection_changed: bool,
}

impl PlatformInput {
    pub fn new() -> Self {
        PlatformInput::default()
    }
}

impl Input for PlatformInput {
    type Held = mend_input::Selection;

    fn capture(&mut self) -> Result<(String, Self::Held), String> {
        let selection = mend_input::capture().map_err(reason)?;
        let text = selection.text.clone();
        Ok((text, selection))
    }

    fn replace(&mut self, held: Self::Held, text: &str) -> Result<(), String> {
        match mend_input::replace(held, text) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.selection_changed = matches!(error, mend_input::Error::SelectionChanged);
                Err(reason(error))
            }
        }
    }

    fn cancel(&mut self, held: Self::Held) {
        let _ = mend_input::cancel(held);
    }

    fn keep(&mut self, text: &str) -> bool {
        keeps_the_clipboard(text, self.selection_changed) && mend_input::keep(text).is_ok()
    }
}

fn keeps_the_clipboard(text: &str, selection_changed: bool) -> bool {
    !selection_changed && !text.trim().is_empty()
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
    settings: Settings,
}

impl HarperRules {
    pub fn new() -> Self {
        let settings = saved_settings();
        HarperRules::with_settings(settings.options(saved_words()), settings)
    }

    #[cfg(test)]
    fn with(options: Options) -> Self {
        HarperRules::with_settings(options, Settings::default())
    }

    fn with_settings(options: Options, settings: Settings) -> Self {
        HarperRules {
            checker: Checker::with_options(options.clone()),
            options,
            settings,
        }
    }

    fn recorded(&self, entry: &Entry) -> Option<Entry> {
        if !self.settings.keep_history {
            return None;
        }
        let mut entry = entry.clone();
        entry.settings = self.snapshot();
        Some(entry)
    }

    fn snapshot(&self) -> Snapshot {
        let mut snapshot = Snapshot::of(&self.settings);
        snapshot.tone = settings::tone_name(self.options.tone).to_string();
        snapshot.dialect = settings::dialect_name(self.options.dialect).to_string();
        snapshot.brazilian_rules = self.options.brazilian_rules;
        snapshot
    }

    fn rebuild(&mut self, options: Options) {
        self.checker = Checker::with_options(options.clone());
        self.options = options;
    }

    fn reconfigure_with(&mut self, options: Options, settings: Settings, words: Vec<String>) {
        let options = Options { words, ..options };
        self.settings = settings;
        if options != self.options {
            self.rebuild(options);
        }
    }
}

pub fn saved_settings() -> Settings {
    settings::default_path()
        .and_then(|path| settings::load(&path).ok())
        .unwrap_or_default()
}

pub fn saved_options() -> Options {
    saved_settings().options(saved_words())
}

pub fn saved_words() -> Vec<String> {
    user_words::default_path()
        .and_then(|path| user_words::load(&path).ok())
        .unwrap_or_default()
}

pub fn first_launch() -> bool {
    let Some(path) = settings::default_path() else {
        return false;
    };
    greet_once(&path)
}

fn greet_once(path: &Path) -> bool {
    if path.exists() {
        return false;
    }
    settings::save(path, &saved_settings()).is_ok()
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
        if let Ok(words) = user_words::load(&path) {
            options.words = words;
        }
        self.rebuild(options);
        Ok(())
    }

    fn attempt(&mut self, text: &str) -> Attempt {
        let fixed = self.checker.fix(text, Format::Plain, FixMode::Safe);
        let suggestions = fixed
            .remaining
            .iter()
            .filter_map(|issue| {
                let first = issue.replacements.first()?;
                let original = if issue.original.is_empty() {
                    "(insert)"
                } else {
                    issue.original.as_str()
                };
                Some(format!("\"{original}\" -> \"{first}\" ({})", issue.message))
            })
            .collect();
        Attempt {
            input: text.to_string(),
            fixed: fixed.text,
            changes: fixed.applied.len(),
            suggestions,
        }
    }

    fn reconfigure(&mut self, options: Options) {
        self.reconfigure_with(options, saved_settings(), saved_words());
    }

    fn record(&mut self, entry: &Entry) {
        if let Some(entry) = self.recorded(entry) {
            let _ = history::append(&entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mend_core::model::ModelId;
    use mend_core::{Dialect, Tone};

    #[test]
    fn a_moved_selection_keeps_the_clipboard_out_of_it() {
        assert!(keeps_the_clipboard("the cat", false));
        assert!(
            !keeps_the_clipboard("the cat", true),
            "the selection changed under us"
        );
        assert!(
            !keeps_the_clipboard("   ", false),
            "an empty text is not worth the clipboard"
        );
    }

    #[test]
    fn a_history_entry_is_filled_only_when_the_flag_is_on() {
        let entry = Entry::new(history::APP, "I have 25 years.", history::APPLIED);
        let off = HarperRules::with(Options::default());
        assert!(off.recorded(&entry).is_none(), "history is off by default");
        let settings = Settings {
            keep_history: true,
            model: ModelId::RulesOnly,
            ..Settings::default()
        };
        let options = Options {
            tone: Tone::Formal,
            dialect: Dialect::British,
            brazilian_rules: false,
            ..Options::default()
        };
        let on = HarperRules::with_settings(options, settings);
        let filled = on.recorded(&entry).expect("the flag is on");
        assert_eq!(filled.input, "I have 25 years.");
        assert_eq!(filled.outcome, history::APPLIED);
        assert_eq!(filled.settings.tone, "formal");
        assert_eq!(filled.settings.dialect, "uk");
        assert!(!filled.settings.brazilian_rules);
        assert_eq!(filled.settings.model, "rules-only");
    }

    #[test]
    fn the_checker_flags_a_misspelled_word() {
        let mut rules = HarperRules {
            checker: Checker::new(),
            options: Options::default(),
            settings: Settings::default(),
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
    fn an_attempt_applies_the_fixes_the_popup_preselects() {
        let mut rules = HarperRules::with(Options::default());
        let attempt = rules.attempt("I have 25 years.");
        assert_ne!(attempt.fixed, attempt.input);
        assert!(attempt.changes >= 1);
        assert_eq!(attempt.input, "I have 25 years.");
    }

    #[test]
    fn an_attempt_leaves_the_fixes_the_popup_would_not_preselect() {
        let mut rules = HarperRules::with(Options::default());
        for input in ["I spoke with Jhonatan yesterday", "I met Jhon at the party"] {
            let attempt = rules.attempt(input);
            assert_eq!(
                attempt.fixed, input,
                "{input} keeps the name the popup leaves alone"
            );
            assert_eq!(attempt.changes, 0);
        }
    }

    #[test]
    fn a_reconfigure_takes_the_words_from_the_words_file() {
        let mut rules = HarperRules::with(Options::default());
        assert!(
            rules
                .check("Pedrinho arrived.")
                .iter()
                .any(|issue| issue.kind.is_spelling())
        );
        rules.reconfigure_with(
            Options::default(),
            Settings::default(),
            vec!["Pedrinho".to_string()],
        );
        assert!(rules.check("Pedrinho arrived.").is_empty());
    }

    #[test]
    fn a_reconfigure_ignores_a_stale_word_list_from_the_settings_pane() {
        let words = vec!["Pedrinho".to_string()];
        let mut rules = HarperRules::with(Options {
            words,
            ..Options::default()
        });
        rules.reconfigure_with(Options::default(), Settings::default(), Vec::new());
        assert!(
            rules
                .check("Pedrinho arrived.")
                .iter()
                .any(|issue| issue.kind.is_spelling()),
            "the words file wins over the pane's startup snapshot"
        );
    }

    #[test]
    fn a_reconfigure_picks_up_the_history_flag_without_a_restart() {
        let mut rules = HarperRules::with(Options::default());
        let entry = Entry::new(history::APP, "I have 25 years.", history::APPLIED);
        assert!(rules.recorded(&entry).is_none(), "history starts off");
        rules.reconfigure_with(
            Options::default(),
            Settings {
                keep_history: true,
                ..Settings::default()
            },
            Vec::new(),
        );
        assert!(
            rules.recorded(&entry).is_some(),
            "the pane's switch takes effect on the next check"
        );
    }

    #[test]
    fn the_first_launch_greets_once() {
        let dir = std::env::temp_dir().join(format!("mend-first-launch-{}", std::process::id()));
        let path = dir.join("settings.toml");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            greet_once(&path),
            "a missing settings file is a first launch"
        );
        assert!(
            path.exists(),
            "the first launch leaves the settings file behind"
        );
        assert!(!greet_once(&path), "the greeting is a one-time thing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_first_launch_that_cannot_save_its_settings_does_not_greet_again() {
        let dir =
            std::env::temp_dir().join(format!("mend-first-launch-blocked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("creates the temp directory");
        let blocker = dir.join("blocked");
        std::fs::write(&blocker, "not a directory").expect("writes the blocker");
        let path = blocker.join("settings.toml");
        assert!(
            !greet_once(&path),
            "a greeting whose settings file cannot be written is not shown on every launch"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
