use mend_core::{Issue, Options};

use crate::popup::{Outcome, Review, State};

pub const SLOW_CHECK_MS: u64 = 150;
pub const ERROR_CARD_MS: u64 = 2_500;
pub const CLEAN_CARD_MS: u64 = 1_200;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Trigger,
    Outcome(Outcome),
    Captured(Result<String, String>),
    Checked(Vec<Issue>),
    Rechecked(Result<Vec<Issue>, String>),
    Applied(Result<(), String>),
    Tried(Attempt),
    Hidden,
    Tick(u64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attempt {
    pub input: String,
    pub fixed: String,
    pub changes: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Capture,
    Check,
    AddWord(String),
    Replace(String),
    Release,
    Try(String),
    Reconfigure(Options),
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
    Reading {
        since: u64,
        card: bool,
    },
    Card {
        until: u64,
        step: Step,
    },
    Reviewing,
    Refreshing,
    Hiding(Step),
    Delivering,
}

#[derive(Debug, Default)]
pub struct Controller {
    phase: Phase,
    clock: u64,
    text: String,
}

impl Controller {
    pub fn new() -> Self {
        Controller::default()
    }

    pub fn busy(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    pub fn reviewing(&self) -> bool {
        matches!(self.phase, Phase::Reviewing)
    }

    pub fn event(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Trigger => self.trigger(),
            Event::Outcome(outcome) => self.outcome(outcome),
            Event::Captured(result) => self.captured(result),
            Event::Checked(issues) => self.checked(issues, true),
            Event::Rechecked(result) => match result {
                Ok(issues) => self.checked(issues, false),
                Err(message) => self.error(message),
            },
            Event::Applied(result) => self.applied(result),
            Event::Tried(_) => Vec::new(),
            Event::Hidden => self.hidden(),
            Event::Tick(now) => self.tick(now),
        }
    }

    fn trigger(&mut self) -> Vec<Effect> {
        match &self.phase {
            Phase::Reviewing => self.cancel(),
            Phase::Idle => {
                self.text.clear();
                self.phase = Phase::Reading {
                    since: self.clock,
                    card: false,
                };
                vec![Effect::Capture]
            }
            _ => Vec::new(),
        }
    }

    fn outcome(&mut self, outcome: Outcome) -> Vec<Effect> {
        if !self.reviewing() {
            return Vec::new();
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
        self.phase = Phase::Hiding(Step::Replace(text));
        vec![Effect::Hide]
    }

    fn cancel(&mut self) -> Vec<Effect> {
        self.phase = Phase::Hiding(Step::Restore);
        vec![Effect::Hide]
    }

    fn add_word(&mut self, word: String) -> Vec<Effect> {
        self.phase = Phase::Refreshing;
        vec![
            Effect::Show {
                state: State::Checking,
                keys: false,
            },
            Effect::AddWord(word),
        ]
    }

    fn captured(&mut self, result: Result<String, String>) -> Vec<Effect> {
        match result {
            Ok(text) => {
                self.text = text;
                vec![Effect::Check]
            }
            Err(message) => self.error(message),
        }
    }

    fn checked(&mut self, issues: Vec<Issue>, keys: bool) -> Vec<Effect> {
        if issues.is_empty() {
            self.phase = Phase::Card {
                until: self.clock + CLEAN_CARD_MS,
                step: Step::Restore,
            };
            vec![Effect::Show {
                state: State::NoIssues,
                keys: false,
            }]
        } else {
            let state = State::Review(Review::new(self.text.clone(), issues));
            self.phase = Phase::Reviewing;
            vec![Effect::Show { state, keys }]
        }
    }

    fn error(&mut self, message: String) -> Vec<Effect> {
        self.phase = Phase::Card {
            until: self.clock + ERROR_CARD_MS,
            step: Step::Restore,
        };
        vec![Effect::Show {
            state: State::Error(message),
            keys: false,
        }]
    }

    fn applied(&mut self, result: Result<(), String>) -> Vec<Effect> {
        match result {
            Ok(()) => {
                self.phase = Phase::Idle;
                Vec::new()
            }
            Err(message) => self.error(message),
        }
    }

    fn hidden(&mut self) -> Vec<Effect> {
        let step = match &self.phase {
            Phase::Hiding(step) => step.clone(),
            _ => return Vec::new(),
        };
        match step {
            Step::Restore => {
                self.phase = Phase::Idle;
                vec![Effect::Release]
            }
            Step::Replace(text) => {
                self.phase = Phase::Delivering;
                vec![Effect::Replace(text)]
            }
        }
    }

    fn tick(&mut self, now: u64) -> Vec<Effect> {
        self.clock = self.clock.max(now);
        if let Phase::Reading { since, card } = &self.phase
            && !*card
            && self.clock.saturating_sub(*since) >= SLOW_CHECK_MS
        {
            self.phase = Phase::Reading {
                since: *since,
                card: true,
            };
            return vec![Effect::Show {
                state: State::Checking,
                keys: false,
            }];
        }
        if let Phase::Card { until, step } = &self.phase
            && self.clock >= *until
        {
            let step = step.clone();
            self.phase = Phase::Hiding(step);
            return vec![Effect::Hide];
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{SPELLING, Wire};
    use crate::popup::Key;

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

    #[test]
    fn the_checking_card_waits_for_a_slow_check() {
        let mut wire = reading();
        wire.send(Event::Trigger);
        assert_eq!(wire.work(), [Effect::Capture]);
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
        wire.tick(SLOW_CHECK_MS * 4);
        assert!(wire.ui().is_empty(), "the card shows once");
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
            wire.work().is_empty(),
            "nothing is written before the hide took effect"
        );
        wire.send(Event::Hidden);
        assert_eq!(wire.work(), [Effect::Replace(wanted.clone())]);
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
    fn adding_a_word_rechecks_the_same_text_and_comes_back_to_a_review() {
        let text = "apreciate";
        let mut wire = Wire::new()
            .capturing(vec![Ok(text.to_string())])
            .checking(text);
        wire.send(Event::Trigger);
        wire.settle();
        assert!(wire.keys);
        wire.press(Key::AddWord);
        assert_eq!(
            wire.ui(),
            [Effect::Show {
                state: State::Checking,
                keys: false
            }]
        );
        assert_eq!(wire.work(), [Effect::AddWord("apreciate".to_string())]);
        wire.run();
        assert_eq!(wire.worker.rules().added, ["apreciate".to_string()]);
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
    fn a_failing_paste_shows_the_error_card() {
        let mut wire = reading().failing("the clipboard is busy");
        wire.send(Event::Trigger);
        wire.settle();
        wire.press(Key::Enter);
        wire.send(Event::Hidden);
        wire.run();
        assert_eq!(
            wire.ui(),
            [
                Effect::Hide,
                Effect::Show {
                    state: State::Error("the clipboard is busy".to_string()),
                    keys: false
                },
            ]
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
            [Effect::Capture],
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
    fn events_outside_a_run_are_ignored() {
        let mut controller = Controller::new();
        assert!(controller.event(Event::Outcome(Outcome::Cancel)).is_empty());
        assert!(controller.event(Event::Hidden).is_empty());
        assert!(controller.event(Event::Applied(Ok(()))).is_empty());
        assert!(controller.event(Event::Tick(5_000)).is_empty());
        assert!(!controller.busy());
    }
}
