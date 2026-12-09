use mend_core::history;
use mend_core::{Issue, Options};

use crate::popup::{self, Outcome, Review, State};

pub const SLOW_CHECK_MS: u64 = 150;
pub const ERROR_CARD_MS: u64 = 2_500;
pub const CLEAN_CARD_MS: u64 = 1_200;
pub const CHECK_DEADLINE_MS: u64 = 15_000;
pub const HIDE_DEADLINE_MS: u64 = 2_000;

const STALLED: &str = "the checker is not responding, try again";

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Trigger,
    Outcome(Outcome),
    Captured(u64, Result<String, String>),
    Checked(u64, Vec<Issue>),
    Rechecked(u64, Result<Vec<Issue>, String>),
    Applied(u64, Result<(), String>),
    Released,
    Tried(Attempt),
    Failed(String),
    Unavailable(String),
    Hidden,
    Unfocused,
    Tick(u64),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Attempt {
    pub input: String,
    pub fixed: String,
    pub changes: usize,
    pub suggestions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Capture(u64),
    Check(u64),
    AddWord(u64, String),
    Replace(u64, String),
    Release,
    Try(String),
    Reconfigure(Options),
    Record(history::Entry),
    Show { state: State, keys: bool },
    Hide,
}

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Restore,
    Replace(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Idle,
    Capturing {
        since: u64,
        card: bool,
    },
    Checking {
        since: u64,
        card: bool,
    },
    Card {
        until: u64,
        step: Step,
        state: State,
    },
    Reviewing,
    Refreshing {
        since: u64,
    },
    Hiding {
        since: u64,
        step: Step,
    },
    Delivering {
        since: u64,
    },
}

#[derive(Debug, Default)]
pub struct Controller {
    phase: Phase,
    clock: u64,
    session: u64,
    text: String,
    issues: Vec<Issue>,
    added: Vec<Issue>,
    held: Vec<Effect>,
    broken: Option<String>,
    recorded: bool,
}

impl Controller {
    pub fn new() -> Self {
        Controller::default()
    }

    pub fn busy(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    pub fn session(&self) -> u64 {
        self.session
    }

    pub fn reviewing(&self) -> bool {
        matches!(self.phase, Phase::Reviewing)
    }

    fn refreshing(&self) -> bool {
        matches!(self.phase, Phase::Refreshing { .. })
    }

    pub fn problem(&self) -> Option<&str> {
        self.broken.as_deref()
    }

    pub fn event(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Trigger => self.trigger(),
            Event::Outcome(outcome) => self.outcome(outcome),
            Event::Captured(session, result) => self.captured(session, result),
            Event::Checked(session, issues) => self.checked(session, issues),
            Event::Rechecked(session, result) => self.rechecked(session, result),
            Event::Applied(session, result) => self.applied(session, result),
            Event::Failed(message) => self.error(message),
            Event::Unavailable(message) => self.unavailable(message),
            Event::Released => Vec::new(),
            Event::Tried(_) => Vec::new(),
            Event::Hidden => self.hidden(),
            Event::Unfocused => self.unfocused(),
            Event::Tick(now) => self.tick(now),
        }
    }

    fn trigger(&mut self) -> Vec<Effect> {
        match self.phase.clone() {
            Phase::Reviewing => self.cancel(),
            Phase::Idle | Phase::Card { .. } if self.broken.is_some() => self.report(),
            Phase::Idle => self.start(false),
            Phase::Card { .. } => self.start(true),
            _ => Vec::new(),
        }
    }

    fn unavailable(&mut self, message: String) -> Vec<Effect> {
        self.broken = Some(message.clone());
        self.error(message)
    }

    fn report(&mut self) -> Vec<Effect> {
        match self.broken.clone() {
            Some(message) => self.error(message),
            None => Vec::new(),
        }
    }

    fn start(&mut self, card: bool) -> Vec<Effect> {
        self.session += 1;
        self.text.clear();
        self.issues.clear();
        self.added.clear();
        self.held.clear();
        self.recorded = false;
        self.phase = Phase::Capturing {
            since: self.clock,
            card,
        };
        let mut effects = Vec::new();
        if card {
            effects.push(Effect::Show {
                state: State::Checking,
                keys: false,
            });
        }
        effects.push(Effect::Capture(self.session));
        effects
    }

    fn outcome(&mut self, outcome: Outcome) -> Vec<Effect> {
        if !self.reviewing() {
            return match outcome {
                Outcome::AddWord(word) if self.refreshing() => self.add_word(word),
                Outcome::Cancel => self.interrupt(),
                _ => Vec::new(),
            };
        }
        match outcome {
            Outcome::Continue => Vec::new(),
            Outcome::Apply(text) => self.apply(text),
            Outcome::Cancel => self.cancel(),
            Outcome::AddWord(word) => self.add_word(word),
        }
    }

    fn apply(&mut self, text: String) -> Vec<Effect> {
        if text == self.text {
            return self.cancel();
        }
        let mut effects = self.recorded(history::APPLIED, Some(text.clone()), history::PENDING);
        effects.extend(self.stop(Step::Replace(text)));
        effects
    }

    fn cancel(&mut self) -> Vec<Effect> {
        let mut effects = self.recorded(history::CANCELED, None, history::KEPT);
        effects.extend(self.stop(Step::Restore));
        effects
    }

    fn interrupt(&mut self) -> Vec<Effect> {
        if matches!(
            self.phase,
            Phase::Capturing { card: false, .. } | Phase::Checking { card: false, .. }
        ) {
            return self.idle();
        }
        if matches!(
            self.phase,
            Phase::Capturing { .. }
                | Phase::Checking { .. }
                | Phase::Card { .. }
                | Phase::Reviewing
                | Phase::Refreshing { .. }
        ) {
            return self.stop(Step::Restore);
        }
        Vec::new()
    }

    fn add_word(&mut self, word: String) -> Vec<Effect> {
        let wanted = word.trim().to_lowercase();
        let mut added: Vec<Issue> = Vec::new();
        self.issues.retain(|issue| {
            let matches = issue.original.trim().to_lowercase() == wanted;
            if matches {
                added.push(issue.clone());
            }
            !matches
        });
        self.added.extend(added);
        let effect = Effect::AddWord(self.session, word);
        if self.refreshing() {
            self.held.push(effect);
            return Vec::new();
        }
        self.phase = Phase::Refreshing { since: self.clock };
        vec![effect]
    }

    fn captured(&mut self, session: u64, result: Result<String, String>) -> Vec<Effect> {
        if session != self.session {
            return Vec::new();
        }
        let Phase::Capturing { since, card } = self.phase else {
            return vec![Effect::Release];
        };
        match result {
            Ok(text) => {
                self.text = text;
                self.phase = Phase::Checking { since, card };
                let mut effects = Vec::new();
                if card {
                    effects.push(Effect::Show {
                        state: State::Checking,
                        keys: true,
                    });
                }
                effects.push(Effect::Check(self.session));
                effects
            }
            Err(message) => self.error(message),
        }
    }

    fn checked(&mut self, session: u64, issues: Vec<Issue>) -> Vec<Effect> {
        if session != self.session {
            return Vec::new();
        }
        if !matches!(self.phase, Phase::Checking { .. }) {
            return vec![Effect::Release];
        }
        self.review(issues)
    }

    fn rechecked(&mut self, session: u64, result: Result<Vec<Issue>, String>) -> Vec<Effect> {
        if session != self.session || !self.refreshing() {
            return Vec::new();
        }
        match result {
            Err(message) => {
                self.held.clear();
                self.error(message)
            }
            Ok(_) if !self.held.is_empty() => vec![self.next_word()],
            Ok(issues) if issues.is_empty() => self.clean(),
            Ok(issues) if self.known(&issues) => {
                self.phase = Phase::Reviewing;
                Vec::new()
            }
            Ok(issues) => self.review(issues),
        }
    }

    fn next_word(&mut self) -> Effect {
        self.phase = Phase::Refreshing { since: self.clock };
        self.held.remove(0)
    }

    fn known(&self, issues: &[Issue]) -> bool {
        issues.iter().all(|issue| {
            self.issues
                .iter()
                .any(|seen| seen.range == issue.range && seen.original == issue.original)
        })
    }

    fn review(&mut self, issues: Vec<Issue>) -> Vec<Effect> {
        let issues: Vec<Issue> = issues
            .into_iter()
            .filter(|issue| self.text.get(issue.range.clone()).is_some())
            .collect();
        if issues.is_empty() {
            return self.clean();
        }
        self.issues = issues.clone();
        let state = State::Review(Review::new(self.text.clone(), issues));
        self.phase = Phase::Reviewing;
        vec![Effect::Show { state, keys: true }]
    }

    fn clean(&mut self) -> Vec<Effect> {
        let mut effects = self.recorded(history::NO_ISSUES, None, history::PENDING);
        self.issues.clear();
        effects.extend(self.card(State::NoIssues, CLEAN_CARD_MS));
        effects
    }

    fn error(&mut self, message: String) -> Vec<Effect> {
        let mut effects = self.recorded(history::ERROR, None, history::PENDING);
        self.issues.clear();
        effects.extend(self.card(State::Error(message), ERROR_CARD_MS));
        effects
    }

    fn card(&mut self, state: State, life: u64) -> Vec<Effect> {
        self.phase = Phase::Card {
            until: self.clock + life,
            step: Step::Restore,
            state: state.clone(),
        };
        vec![Effect::Show { state, keys: false }]
    }

    fn recorded(&mut self, outcome: &str, output: Option<String>, fallback: &str) -> Vec<Effect> {
        if self.recorded || self.text.is_empty() {
            return Vec::new();
        }
        self.recorded = true;
        let mut entry = history::Entry::new(history::APP, &self.text, outcome);
        let mut issues = match output.as_deref() {
            Some(result) if outcome == history::APPLIED => {
                popup::recorded(&self.text, result, &self.issues)
            }
            _ => self
                .issues
                .iter()
                .map(|issue| history::Issue::of(issue, fallback))
                .collect(),
        };
        issues.extend(
            self.added
                .iter()
                .map(|issue| history::Issue::of(issue, history::ADDED_WORD)),
        );
        issues.sort_by_key(|issue| issue.start);
        entry.issues = issues;
        entry.output = output;
        vec![Effect::Record(entry)]
    }

    fn applied(&mut self, session: u64, result: Result<(), String>) -> Vec<Effect> {
        if session != self.session || !matches!(self.phase, Phase::Delivering { .. }) {
            return Vec::new();
        }
        match result {
            Ok(()) => {
                self.phase = Phase::Idle;
                Vec::new()
            }
            Err(message) => self.error(message),
        }
    }

    fn stop(&mut self, step: Step) -> Vec<Effect> {
        self.held.clear();
        self.phase = Phase::Hiding {
            since: self.clock,
            step,
        };
        vec![Effect::Hide]
    }

    fn idle(&mut self) -> Vec<Effect> {
        self.held.clear();
        self.phase = Phase::Idle;
        self.issues.clear();
        vec![Effect::Release]
    }

    fn hidden(&mut self) -> Vec<Effect> {
        let step = match self.phase.clone() {
            Phase::Card { state, .. } => return vec![Effect::Show { state, keys: false }],
            Phase::Hiding { step, .. } => step,
            _ => return Vec::new(),
        };
        match step {
            Step::Restore => self.idle(),
            Step::Replace(text) => {
                self.phase = Phase::Delivering { since: self.clock };
                vec![Effect::Replace(self.session, text)]
            }
        }
    }

    fn unfocused(&mut self) -> Vec<Effect> {
        if !matches!(self.phase, Phase::Reviewing | Phase::Refreshing { .. }) {
            return Vec::new();
        }
        self.cancel()
    }

    fn tick(&mut self, now: u64) -> Vec<Effect> {
        self.clock = self.clock.max(now);
        let clock = self.clock;
        let age = move |since: u64| clock.saturating_sub(since);
        match self.phase.clone() {
            Phase::Capturing { since, card } => {
                if age(since) >= CHECK_DEADLINE_MS {
                    return self.error(STALLED.to_string());
                }
                if !card && age(since) >= SLOW_CHECK_MS {
                    self.phase = Phase::Capturing { since, card: true };
                    return vec![Effect::Show {
                        state: State::Checking,
                        keys: false,
                    }];
                }
                Vec::new()
            }
            Phase::Checking { since, card } => {
                if age(since) >= CHECK_DEADLINE_MS {
                    return self.error(STALLED.to_string());
                }
                if !card && age(since) >= SLOW_CHECK_MS {
                    self.phase = Phase::Checking { since, card: true };
                    return vec![Effect::Show {
                        state: State::Checking,
                        keys: true,
                    }];
                }
                Vec::new()
            }
            Phase::Refreshing { since } | Phase::Delivering { since } => {
                if age(since) >= CHECK_DEADLINE_MS {
                    return self.error(STALLED.to_string());
                }
                Vec::new()
            }
            Phase::Card { until, step, .. } => {
                if clock >= until {
                    self.phase = Phase::Hiding { since: clock, step };
                    return vec![Effect::Hide];
                }
                Vec::new()
            }
            Phase::Hiding { since, .. } => {
                if age(since) >= HIDE_DEADLINE_MS {
                    return self.idle();
                }
                Vec::new()
            }
            Phase::Idle | Phase::Reviewing => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{GRAMMAR, SPELLING, Wire};
    use crate::popup::{Choice, Key};

    fn reading() -> Wire {
        Wire::new()
            .capturing(vec![Ok(SPELLING.to_string())])
            .checking(SPELLING)
    }

    fn result_text(wire: &Wire) -> String {
        let review = wire
            .overlay
            .as_ref()
            .and_then(State::review)
            .expect("a review is open");
        review.result_text()
    }

    fn open_review(wire: &Wire) -> &Review {
        wire.overlay
            .as_ref()
            .and_then(State::review)
            .expect("a review is open")
    }

    fn writes(wire: &Wire) -> Vec<Effect> {
        wire.work()
            .iter()
            .filter(|effect| !matches!(effect, Effect::Record(_)))
            .cloned()
            .collect()
    }

    fn recorded(wire: &mut Wire) -> Vec<mend_core::history::Entry> {
        wire.worker.rules().recorded.clone()
    }

    #[test]
    fn the_checking_card_waits_for_a_slow_check_and_holds_the_keys() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        assert_eq!(wire.work(), [Effect::Capture(wire.session())]);
        assert!(
            wire.ui().is_empty(),
            "nothing shows while the capture is fast"
        );
        wire.tick(SLOW_CHECK_MS - 1);
        assert!(wire.ui().is_empty());
        wire.tick(SLOW_CHECK_MS);
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::Checking,
                keys: false
            }]
        );
        assert!(
            !wire.keys,
            "the capture leaves keyboard focus with the app until the copy finishes"
        );
        wire.tick(SLOW_CHECK_MS * 4);
        assert!(wire.ui().is_empty(), "the card shows once");
        wire.send(Event::Captured(wire.session(), Ok(SPELLING.to_string())));
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::Checking,
                keys: true
            }]
        );
        assert!(wire.keys, "escape has to reach the check that is running");
    }

    #[test]
    fn a_fast_check_shows_the_review_and_takes_the_keys() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.run();
        let shown = wire.ui();
        assert!(matches!(
            shown.as_slice(),
            [Effect::Show {
                state: State::Review(_),
                keys: true
            }]
        ));
        assert!(wire.keys, "the review takes the keys");
        wire.tick(SLOW_CHECK_MS * 2);
        assert!(
            wire.ui().is_empty(),
            "the checking card never appears once the review is up"
        );
    }

    #[test]
    fn a_capture_error_shows_the_error_card_then_restores() {
        let mut wire = Wire::new();
        wire.send(Event::Trigger);
        wire.run();
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::Error("Select some text first".to_string()),
                keys: false
            }]
        );
        wire.tick(ERROR_CARD_MS - 1);
        assert!(wire.ui().is_empty());
        wire.tick(ERROR_CARD_MS);
        assert_eq!(wire.ui(), [Effect::Hide]);
        assert!(!wire.keys);
        wire.send(Event::Hidden);
        wire.run();
        assert!(
            wire.work().is_empty(),
            "a failed capture holds nothing to restore"
        );
        assert!(!wire.controller.busy());
    }

    #[test]
    fn clean_text_shows_no_issues_then_restores_the_clipboard() {
        let mut wire = Wire::new().capturing(vec![Ok("A short note.".to_string())]);
        wire.send(Event::Trigger);
        wire.run();
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::NoIssues,
                keys: false
            }]
        );
        wire.tick(CLEAN_CARD_MS);
        assert_eq!(wire.ui(), [Effect::Hide]);
        wire.send(Event::Hidden);
        wire.run();
        assert_eq!(wire.worker.input().cancelled, ["A short note.".to_string()]);
    }

    #[test]
    fn enter_hides_first_and_only_then_replaces_the_selection() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        let wanted = result_text(&wire);
        wire.press(Key::Enter);
        assert_eq!(wire.ui(), [Effect::Hide]);
        assert!(
            writes(&wire).is_empty(),
            "nothing is written before the hide took effect"
        );
        wire.send(Event::Hidden);
        assert_eq!(
            writes(&wire),
            [Effect::Replace(wire.session(), wanted.clone())]
        );
        wire.run();
        assert_eq!(
            wire.worker.input().replaced,
            [(SPELLING.to_string(), wanted)]
        );
        assert!(wire.worker.input().cancelled.is_empty());
        assert!(!wire.controller.busy());
    }

    #[test]
    fn enter_with_nothing_changed_only_restores_the_clipboard() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        let count = wire
            .overlay
            .as_ref()
            .and_then(State::review)
            .map_or(0, |review| review.changes().len());
        assert!(count > 0, "the sample has something to fix");
        for _ in 0..count {
            wire.press(Key::Backspace);
            wire.press(Key::Tab);
        }
        wire.press(Key::Enter);
        assert_eq!(wire.ui(), [Effect::Hide]);
        wire.send(Event::Hidden);
        wire.run();
        assert!(
            wire.worker.input().replaced.is_empty(),
            "an unchanged text is not pasted"
        );
        assert_eq!(wire.worker.input().cancelled, [SPELLING.to_string()]);
    }

    #[test]
    fn escape_cancels_and_restores_the_clipboard() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        wire.press(Key::Escape);
        assert_eq!(wire.ui(), [Effect::Hide]);
        wire.send(Event::Hidden);
        wire.run();
        assert_eq!(wire.worker.input().cancelled, [SPELLING.to_string()]);
        assert!(wire.worker.input().replaced.is_empty());
    }

    #[test]
    fn escape_during_the_capture_hides_the_card_and_releases_the_text() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.tick(SLOW_CHECK_MS);
        assert!(
            !wire.keys,
            "the checking card waits for capture before taking the keys"
        );
        wire.ui();
        wire.send(Event::Outcome(Outcome::Cancel));
        assert_eq!(wire.ui(), [Effect::Hide]);
        wire.send(Event::Hidden);
        wire.run();
        assert!(!wire.controller.busy());
        assert_eq!(
            wire.worker.input().cancelled,
            [SPELLING.to_string()],
            "a late capture is let go"
        );
        assert!(wire.overlay.is_none(), "no review is left behind");
    }

    #[test]
    fn a_word_added_while_the_recheck_runs_is_still_saved() {
        let text = "i love radiohead and blackpink";
        let mut wire = Wire::new()
            .capturing(vec![Ok(text.to_string())])
            .checking(text);
        wire.send(Event::Trigger);
        wire.settle();
        assert_eq!(
            open_review(&wire).changes().len(),
            2,
            "{:#?}",
            open_review(&wire).changes()
        );
        wire.press(Key::AddWord);
        wire.press(Key::AddWord);
        assert!(
            open_review(&wire).changes().is_empty(),
            "the card takes both rows out at once"
        );
        wire.run();
        assert_eq!(
            wire.worker.rules().added,
            ["radiohead".to_string(), "blackpink".to_string()],
            "the second word is not lost while the first recheck runs"
        );
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::NoIssues,
                keys: false
            }]
        );
        let entries = recorded(&mut wire);
        assert_eq!(entries.len(), 1, "{entries:#?}");
        let added: Vec<&str> = entries[0]
            .issues
            .iter()
            .map(|issue| issue.choice.as_str())
            .collect();
        assert_eq!(added, ["added_word", "added_word"], "{:#?}", entries[0]);
    }

    #[test]
    fn a_word_added_while_the_recheck_runs_leaves_the_other_rows_alone() {
        let text = "i love radiohead and blackpink. This is an test.";
        let mut wire = Wire::new()
            .capturing(vec![Ok(text.to_string())])
            .checking(text);
        wire.send(Event::Trigger);
        wire.settle();
        assert_eq!(
            open_review(&wire).changes().len(),
            3,
            "{:#?}",
            open_review(&wire).changes()
        );
        wire.press(Key::AddWord);
        wire.press(Key::AddWord);
        wire.run();
        assert_eq!(
            wire.worker.rules().added,
            ["radiohead".to_string(), "blackpink".to_string()]
        );
        assert!(
            wire.ui().is_empty(),
            "the review is not rebuilt under the user"
        );
        let review = open_review(&wire);
        assert_eq!(review.changes().len(), 1, "{:#?}", review.changes());
        assert_eq!(review.changes()[0].original, "an");
        assert!(wire.keys, "enter and tab keep working after the rechecks");
    }

    #[test]
    fn escape_during_the_refresh_restores_the_clipboard() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        wire.send(Event::Outcome(Outcome::AddWord("apreciate".to_string())));
        assert!(
            wire.ui().is_empty(),
            "the review stays up while the word is added"
        );
        assert!(wire.keys);
        wire.send(Event::Outcome(Outcome::Cancel));
        assert_eq!(wire.ui(), [Effect::Hide]);
        wire.send(Event::Hidden);
        wire.run();
        assert_eq!(wire.worker.input().cancelled, [SPELLING.to_string()]);
    }

    #[test]
    fn adding_a_word_drops_its_row_and_keeps_the_review_and_its_choices_on_screen() {
        let text = "i love radiohead and blackpink";
        let mut wire = Wire::new()
            .capturing(vec![Ok(text.to_string())])
            .checking(text);
        wire.send(Event::Trigger);
        wire.settle();
        let changes = open_review(&wire).changes().len();
        assert_eq!(changes, 2, "{:#?}", open_review(&wire).changes());
        wire.overlay
            .as_mut()
            .and_then(State::review_mut)
            .expect("a review")
            .focus_change(0);
        wire.choose(0);
        let chosen = open_review(&wire).changes()[0].choice;
        assert_ne!(chosen, Choice::Keep, "the user picked an option");
        wire.press(Key::Tab);
        let focused = open_review(&wire).focus();
        assert_eq!(focused, 1);
        wire.press(Key::AddWord);
        assert!(
            wire.ui().is_empty(),
            "the review is not swapped for a checking card"
        );
        assert!(
            wire.keys,
            "the review keeps the keyboard across the refresh"
        );
        wire.run();
        let review = open_review(&wire);
        assert_eq!(
            review.changes().len(),
            changes - 1,
            "only the accepted word leaves the review"
        );
        assert_eq!(
            review.changes()[0].original,
            "radiohead",
            "{:#?}",
            review.changes()
        );
        assert_eq!(
            review.changes()[0].choice,
            chosen,
            "the earlier choice survives"
        );
        assert_eq!(review.focus(), 0, "the focus follows the row that is left");
        assert!(wire.keys, "enter and tab keep working after the recheck");
        assert_eq!(wire.worker.rules().added, ["blackpink".to_string()]);
    }

    #[test]
    fn adding_the_last_word_clears_the_review_and_restores_the_clipboard() {
        let text = "the qwrtplk here.";
        let mut wire = Wire::new()
            .capturing(vec![Ok(text.to_string())])
            .checking(text);
        wire.send(Event::Trigger);
        wire.settle();
        assert_eq!(
            open_review(&wire).changes().len(),
            1,
            "{:#?}",
            open_review(&wire).changes()
        );
        wire.send(Event::Outcome(Outcome::AddWord("qwrtplk".to_string())));
        assert!(wire.keys, "the keys stay while the word is added");
        wire.run();
        assert_eq!(wire.worker.rules().added, ["qwrtplk".to_string()]);
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::NoIssues,
                keys: false
            }]
        );
        wire.tick(CLEAN_CARD_MS);
        wire.send(Event::Hidden);
        wire.run();
        assert_eq!(wire.worker.input().cancelled, [text.to_string()]);
    }

    #[test]
    fn a_recheck_that_finds_new_issues_rebuilds_the_review() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        wire.send(Event::Outcome(Outcome::AddWord("apreciate".to_string())));
        assert!(wire.ui().is_empty());
        let text = "Can I make a question?";
        wire.controller.text = text.to_string();
        wire.send(Event::Rechecked(
            wire.session(),
            Ok(crate::fake::issues(text)),
        ));
        let shown = wire.ui();
        assert!(matches!(
            shown.as_slice(),
            [Effect::Show {
                state: State::Review(_),
                keys: true
            }]
        ));
        assert!(wire.keys);
        assert_eq!(
            open_review(&wire).original(),
            text,
            "the review is rebuilt for the captured text"
        );
        assert!(
            !open_review(&wire).changes().is_empty(),
            "the new issues are shown"
        );
    }

    #[test]
    fn a_failing_paste_keeps_the_fixed_text_and_says_so() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        let wanted = result_text(&wire);
        wire.worker.input().replace_failure = Some("the selected text changed".to_string());
        wire.press(Key::Enter);
        wire.send(Event::Hidden);
        wire.run();
        assert_eq!(
            wire.worker.input().kept,
            [wanted],
            "the fix is not thrown away"
        );
        let shown = wire.ui();
        let [
            Effect::Hide,
            Effect::Show {
                state: State::Error(message),
                keys: false,
            },
        ] = shown.as_slice()
        else {
            panic!("expected the card: {shown:?}");
        };
        assert!(
            message.starts_with("the selected text changed") && message.contains("clipboard"),
            "{message}"
        );
        wire.tick(ERROR_CARD_MS);
        assert_eq!(wire.ui(), [Effect::Hide]);
    }

    #[test]
    fn the_shortcut_while_reviewing_cancels() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        wire.send(Event::Trigger);
        assert_eq!(wire.ui(), [Effect::Hide]);
        wire.send(Event::Hidden);
        wire.run();
        assert_eq!(wire.worker.input().cancelled, [SPELLING.to_string()]);
    }

    #[test]
    fn the_shortcut_while_busy_is_ignored() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.send(Event::Trigger);
        assert_eq!(
            wire.work(),
            [Effect::Capture(wire.session())],
            "the second press changes nothing"
        );
        wire.run();
        assert!(matches!(
            wire.ui().as_slice(),
            [Effect::Show {
                state: State::Review(_),
                keys: true
            }]
        ));
    }

    #[test]
    fn the_shortcut_on_an_error_card_starts_a_new_check() {
        let mut wire = Wire::new()
            .capturing(vec![
                Err("Select some text first".to_string()),
                Ok(SPELLING.to_string()),
            ])
            .checking(SPELLING);
        wire.send(Event::Trigger);
        wire.run();
        assert!(matches!(
            wire.ui().as_slice(),
            [Effect::Show {
                state: State::Error(_),
                keys: false
            }]
        ));
        wire.send(Event::Trigger);
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::Checking,
                keys: false
            }],
            "the press replaces the card with a fresh check"
        );
        assert_eq!(wire.work(), [Effect::Capture(wire.session())]);
        wire.run();
        assert!(matches!(
            wire.ui().last(),
            Some(Effect::Show {
                state: State::Review(_),
                keys: true
            })
        ));
        wire.tick(ERROR_CARD_MS * 4);
        assert!(
            wire.ui().is_empty(),
            "the dismissed card never hides the review"
        );
    }

    #[test]
    fn a_checker_that_never_answers_gives_the_popup_back() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.tick(CHECK_DEADLINE_MS - 1);
        assert!(matches!(
            wire.ui().as_slice(),
            [Effect::Show {
                state: State::Checking,
                keys: false
            }]
        ));
        wire.tick(CHECK_DEADLINE_MS);
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::Error(STALLED.to_string()),
                keys: false
            }]
        );
        wire.tick(CHECK_DEADLINE_MS + ERROR_CARD_MS);
        assert_eq!(wire.ui(), [Effect::Hide]);
        wire.send(Event::Hidden);
        wire.run();
        assert!(!wire.controller.busy(), "the shortcut works again");
    }

    #[test]
    fn a_worker_failure_turns_into_an_error_card_the_user_can_leave() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        wire.send(Event::Failed("the checker stopped working".to_string()));
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::Error("the checker stopped working".to_string()),
                keys: false
            }]
        );
        assert!(!wire.keys);
        wire.tick(ERROR_CARD_MS);
        wire.send(Event::Hidden);
        wire.run();
        assert!(!wire.controller.busy());
        wire.send(Event::Trigger);
        assert_eq!(
            wire.work(),
            [Effect::Capture(wire.session())],
            "the next press checks again"
        );
    }

    #[test]
    fn a_checker_that_never_comes_back_says_so_without_a_dead_check() {
        let message = "the checker could not start";
        let mut wire = reading();
        wire.send(Event::Unavailable(message.to_string()));
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::Error(message.to_string()),
                keys: false
            }]
        );
        wire.tick(ERROR_CARD_MS);
        wire.send(Event::Hidden);
        wire.run();
        wire.ui();
        wire.send(Event::Trigger);
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::Error(message.to_string()),
                keys: false
            }],
            "the press reports the failure at once instead of hanging on a checking card"
        );
        assert!(
            wire.work().is_empty(),
            "nothing is handed to a worker that is gone"
        );
    }

    #[test]
    fn a_late_check_does_not_resurrect_a_cancelled_review() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.run();
        assert!(wire.keys);
        wire.send(Event::Outcome(Outcome::Cancel));
        wire.ui();
        wire.send(Event::Hidden);
        wire.run();
        wire.ui();
        wire.send(Event::Checked(
            wire.session(),
            crate::fake::issues(SPELLING),
        ));
        assert!(wire.ui().is_empty(), "the stale result is dropped");
        assert!(wire.overlay.is_none());
        assert!(!wire.keys);
    }

    #[test]
    fn a_check_from_a_stalled_run_cannot_open_a_review_for_the_next_one() {
        let mut wire = Wire::new()
            .capturing(vec![Ok(SPELLING.to_string()), Ok(GRAMMAR.to_string())])
            .checking(GRAMMAR);
        wire.send(Event::Trigger);
        let stalled = wire.session();
        wire.tick(CHECK_DEADLINE_MS);
        assert!(matches!(
            wire.ui().as_slice(),
            [Effect::Show {
                state: State::Error(_),
                keys: false
            }]
        ));
        wire.send(Event::Trigger);
        assert_eq!(wire.session(), stalled + 1, "the card starts a fresh run");
        assert!(matches!(
            wire.ui().as_slice(),
            [Effect::Show {
                state: State::Checking,
                keys: false
            }]
        ));
        wire.send(Event::Checked(stalled, crate::fake::issues(SPELLING)));
        assert!(
            wire.ui().is_empty(),
            "the abandoned run's answer is dropped"
        );
        assert!(
            wire.overlay.as_ref().and_then(State::review).is_none(),
            "no review is opened for text nobody captured"
        );
        wire.send(Event::Captured(stalled, Ok(SPELLING.to_string())));
        assert!(
            wire.overlay.as_ref().and_then(State::review).is_none(),
            "a late capture from the abandoned run is dropped too"
        );
        wire.run();
        assert_eq!(
            open_review(&wire).original(),
            GRAMMAR,
            "the review belongs to the new run"
        );
        assert!(!result_text(&wire).is_empty(), "the new run can be applied");
    }

    #[test]
    fn check_ranges_that_do_not_fit_the_captured_text_never_open_a_review() {
        let mut wire = Wire::new().capturing(vec![Ok("Hi.".to_string())]);
        wire.send(Event::Trigger);
        wire.send(Event::Captured(wire.session(), Ok("Hi.".to_string())));
        wire.send(Event::Checked(
            wire.session(),
            crate::fake::issues(SPELLING),
        ));
        assert!(
            wire.overlay.as_ref().and_then(State::review).is_none(),
            "a review cannot carry a range the text does not have"
        );
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::NoIssues,
                keys: false
            }]
        );
    }

    #[test]
    fn enter_writes_one_history_entry_with_the_choices_it_applied() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        let wanted = result_text(&wire);
        wire.press(Key::Enter);
        wire.send(Event::Hidden);
        wire.run();
        let entries = recorded(&mut wire);
        assert_eq!(entries.len(), 1, "{entries:#?}");
        let entry = &entries[0];
        assert_eq!(entry.source, "app");
        assert_eq!(entry.outcome, "applied");
        assert_eq!(entry.input, SPELLING);
        assert_eq!(entry.output.as_deref(), Some(wanted.as_str()));
        assert_eq!(entry.ts.len(), 20, "{}", entry.ts);
        assert!(!entry.issues.is_empty(), "{entry:#?}");
        for issue in &entry.issues {
            assert_eq!(
                &entry.input[issue.start..issue.end],
                issue.original,
                "{issue:#?}"
            );
        }
        assert!(
            entry
                .issues
                .iter()
                .any(|issue| issue.choice.starts_with("applied:")),
            "{entry:#?}"
        );
    }

    #[test]
    fn the_review_cancels_when_the_panel_loses_the_keys() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        assert!(wire.keys, "the review holds the keys");
        wire.send(Event::Unfocused);
        assert_eq!(wire.ui(), [Effect::Hide], "the card goes away");
        wire.send(Event::Hidden);
        wire.run();
        assert_eq!(
            wire.worker.input().cancelled,
            [SPELLING.to_string()],
            "the clipboard comes back"
        );
        let entries = recorded(&mut wire);
        assert_eq!(entries.len(), 1, "{entries:#?}");
        assert_eq!(entries[0].outcome, "canceled");
    }

    #[test]
    fn a_check_and_a_card_ignore_the_panel_losing_the_keys() {
        let mut controller = Controller::new();
        controller.event(Event::Tick(0));
        controller.event(Event::Trigger);
        controller.event(Event::Captured(1, Ok(SPELLING.to_string())));
        assert!(
            controller.event(Event::Unfocused).is_empty(),
            "a check that is already running still finishes"
        );
        let shown = controller.event(Event::Failed("the checker stopped".to_string()));
        assert!(
            matches!(
                shown.last(),
                Some(Effect::Show {
                    state: State::Error(_),
                    keys: false
                })
            ),
            "{shown:?}"
        );
        assert!(
            controller.event(Event::Unfocused).is_empty(),
            "a card that takes no keys was never focused"
        );
    }

    #[test]
    fn adding_a_word_stops_when_the_panel_loses_the_keys() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        wire.send(Event::Outcome(Outcome::AddWord("apreciate".to_string())));
        assert!(wire.ui().is_empty(), "the review stays up while it looks");
        wire.send(Event::Unfocused);
        assert_eq!(
            wire.ui(),
            [Effect::Hide],
            "the refresh gives up with the keys"
        );
    }

    #[test]
    fn escape_writes_a_canceled_entry_that_kept_the_text() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        wire.press(Key::Escape);
        wire.send(Event::Hidden);
        wire.run();
        let entries = recorded(&mut wire);
        assert_eq!(entries.len(), 1, "{entries:#?}");
        assert_eq!(entries[0].outcome, "canceled");
        assert_eq!(entries[0].output, None);
        assert!(
            entries[0].issues.iter().all(|issue| issue.choice == "kept"),
            "{:#?}",
            entries[0].issues
        );
    }

    #[test]
    fn clean_text_writes_one_entry_and_leaves_no_issues_in_it() {
        let mut wire = Wire::new().capturing(vec![Ok("A short note.".to_string())]);
        wire.send(Event::Trigger);
        wire.run();
        let entries = recorded(&mut wire);
        assert_eq!(entries.len(), 1, "{entries:#?}");
        assert_eq!(entries[0].outcome, "no_issues");
        assert_eq!(entries[0].input, "A short note.");
        assert_eq!(entries[0].output, None);
        assert!(entries[0].issues.is_empty(), "{:#?}", entries[0].issues);
    }

    #[test]
    fn a_failed_capture_leaves_the_history_alone() {
        let mut wire = Wire::new();
        wire.send(Event::Trigger);
        wire.run();
        assert!(
            recorded(&mut wire).is_empty(),
            "nothing was read, so nothing is written"
        );
    }

    #[test]
    fn a_failure_after_the_entry_is_written_does_not_write_another() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        wire.worker.input().replace_failure = Some("the selected text changed".to_string());
        wire.press(Key::Enter);
        wire.send(Event::Hidden);
        wire.run();
        let entries = recorded(&mut wire);
        assert_eq!(entries.len(), 1, "{entries:#?}");
        assert_eq!(entries[0].outcome, "applied");
    }

    #[test]
    fn a_checker_failure_mid_review_writes_one_error_entry_with_the_issues_pending() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        wire.settle();
        wire.send(Event::Failed("the checker stopped working".to_string()));
        wire.run();
        let entries = recorded(&mut wire);
        assert_eq!(entries.len(), 1, "{entries:#?}");
        assert_eq!(entries[0].outcome, "error");
        assert_eq!(entries[0].output, None);
        assert!(
            entries[0]
                .issues
                .iter()
                .all(|issue| issue.choice == "pending"),
            "{:#?}",
            entries[0].issues
        );
    }

    #[test]
    fn a_word_sent_to_the_dictionary_is_recorded_even_though_its_row_disappears() {
        let text = "the qwrtplk here.";
        let mut wire = Wire::new()
            .capturing(vec![Ok(text.to_string())])
            .checking(text);
        wire.send(Event::Trigger);
        wire.settle();
        assert_eq!(
            open_review(&wire).changes().len(),
            1,
            "{:#?}",
            open_review(&wire).changes()
        );
        wire.send(Event::Outcome(Outcome::AddWord("qwrtplk".to_string())));
        wire.run();
        let entries = recorded(&mut wire);
        assert_eq!(entries.len(), 1, "{entries:#?}");
        assert_eq!(entries[0].outcome, "no_issues");
        assert_eq!(entries[0].issues.len(), 1, "{:#?}", entries[0].issues);
        assert_eq!(entries[0].issues[0].original, "qwrtplk");
        assert_eq!(entries[0].issues[0].choice, "added_word");
    }

    #[test]
    fn escape_takes_the_card_down_without_waiting_for_its_timeout() {
        let mut wire = Wire::new();
        wire.send(Event::Trigger);
        wire.run();
        assert!(matches!(
            wire.ui().as_slice(),
            [Effect::Show {
                state: State::Error(_),
                keys: false
            }]
        ));
        wire.send(Event::Outcome(Outcome::Cancel));
        assert_eq!(wire.ui(), [Effect::Hide]);
        wire.send(Event::Hidden);
        wire.run();
        assert!(!wire.controller.busy());
        wire.tick(ERROR_CARD_MS * 4);
        assert!(
            wire.ui().is_empty(),
            "the dismissed card never hides anything again"
        );
    }

    #[test]
    fn the_shortcut_on_a_no_issues_card_starts_a_new_check() {
        let mut wire = Wire::new().capturing(vec![
            Ok("A short note.".to_string()),
            Ok(SPELLING.to_string()),
        ]);
        wire.send(Event::Trigger);
        wire.run();
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::NoIssues,
                keys: false
            }]
        );
        wire.worker.rules().issues = crate::fake::issues(SPELLING);
        wire.send(Event::Trigger);
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::Checking,
                keys: false
            }],
            "the press replaces the card with a fresh check"
        );
        assert_eq!(wire.work(), [Effect::Capture(wire.session())]);
        wire.run();
        assert!(matches!(
            wire.ui().last(),
            Some(Effect::Show {
                state: State::Review(_),
                keys: true
            })
        ));
    }

    #[test]
    fn events_outside_a_run_are_ignored() {
        let mut controller = Controller::new();
        assert!(controller.event(Event::Outcome(Outcome::Cancel)).is_empty());
        assert!(controller.event(Event::Hidden).is_empty());
        assert!(controller.event(Event::Applied(0, Ok(()))).is_empty());
        assert!(
            controller
                .event(Event::Rechecked(0, Ok(Vec::new())))
                .is_empty()
        );
        assert!(controller.event(Event::Tick(5_000)).is_empty());
        assert!(!controller.busy());
    }

    #[test]
    fn a_card_hidden_to_release_the_keys_comes_back_without_them() {
        let mut controller = Controller::new();
        let message = "the checker stopped".to_string();
        controller.event(Event::Tick(CLEAN_CARD_MS));
        assert_eq!(
            controller.event(Event::Failed(message.clone())),
            [Effect::Show {
                state: State::Error(message.clone()),
                keys: false
            }]
        );
        assert_eq!(
            controller.event(Event::Hidden),
            [Effect::Show {
                state: State::Error(message),
                keys: false
            }],
            "the card returns after the hide that gave the keys back"
        );
        assert_eq!(
            controller.event(Event::Tick(CLEAN_CARD_MS + ERROR_CARD_MS)),
            [Effect::Hide],
            "and it still goes away when its time is up"
        );
    }
}
