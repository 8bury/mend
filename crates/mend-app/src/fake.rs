use std::sync::{Mutex, OnceLock};

use mend_core::history::Entry;
use mend_core::{Checker, Format, Issue, Options};

use crate::controller::{Attempt, Controller, Effect, Event};
use crate::popup::{Key, State};
use crate::worker::{Input, Rules, Worker};

pub const SPELLING: &str = "I apreciate your patience with me.";
pub const GRAMMAR: &str = "Can I make a question about the API?";

pub fn issues(text: &str) -> Vec<Issue> {
    static CHECKER: OnceLock<Mutex<Checker>> = OnceLock::new();
    let checker = CHECKER.get_or_init(|| Mutex::new(Checker::new()));
    let mut checker = checker
        .lock()
        .expect("the shared checker is never poisoned");
    checker.check(text, Format::Plain)
}

#[derive(Debug, Default)]
pub struct FakeInput {
    pub captures: Vec<Result<String, String>>,
    pub replaced: Vec<(String, String)>,
    pub replace_failure: Option<String>,
    pub cancelled: Vec<String>,
    pub kept: Vec<String>,
}

impl Input for FakeInput {
    type Held = String;

    fn capture(&mut self) -> Result<(String, String), String> {
        if self.captures.is_empty() {
            return Err("Select some text first".to_string());
        }
        let text = self.captures.remove(0)?;
        Ok((text.clone(), text))
    }

    fn replace(&mut self, held: String, text: &str) -> Result<(), String> {
        if let Some(failure) = self.replace_failure.take() {
            return Err(failure);
        }
        self.replaced.push((held, text.to_string()));
        Ok(())
    }

    fn cancel(&mut self, held: String) {
        self.cancelled.push(held);
    }

    fn keep(&mut self, text: &str) -> bool {
        self.kept.push(text.to_string());
        true
    }
}

#[derive(Debug, Default)]
pub struct FakeRules {
    pub issues: Vec<Issue>,
    pub added: Vec<String>,
    pub failure: Option<String>,
    pub configured: Option<Options>,
    pub attempt: Option<Attempt>,
    pub recorded: Vec<Entry>,
    pub panic: bool,
}

impl Rules for FakeRules {
    fn check(&mut self, _text: &str) -> Vec<Issue> {
        assert!(!self.panic, "the fake checker blew up");
        self.issues.clone()
    }

    fn add_word(&mut self, word: &str) -> Result<(), String> {
        if let Some(failure) = self.failure.take() {
            return Err(failure);
        }
        self.added.push(word.to_string());
        self.issues.retain(|issue| issue.original != word);
        Ok(())
    }

    fn attempt(&mut self, text: &str) -> Attempt {
        self.attempt.clone().unwrap_or_else(|| Attempt {
            input: text.to_string(),
            fixed: text.to_string(),
            changes: 0,
            suggestions: Vec::new(),
        })
    }

    fn reconfigure(&mut self, options: Options) {
        self.configured = Some(options);
    }

    fn record(&mut self, entry: &Entry) {
        self.recorded.push(entry.clone());
    }
}

pub struct Wire {
    pub controller: Controller,
    pub worker: Worker<FakeInput, FakeRules>,
    pub overlay: Option<State>,
    pub keys: bool,
    ui: Vec<Effect>,
    work: Vec<Effect>,
}

impl Default for Wire {
    fn default() -> Self {
        Wire::new()
    }
}

impl Wire {
    pub fn new() -> Self {
        Wire {
            controller: Controller::new(),
            worker: Worker::new(FakeInput::default(), FakeRules::default()),
            overlay: None,
            keys: false,
            ui: Vec::new(),
            work: Vec::new(),
        }
    }

    pub fn capturing(mut self, captures: Vec<Result<String, String>>) -> Self {
        self.worker.input().captures = captures;
        self
    }

    pub fn checking(mut self, text: &str) -> Self {
        self.worker.rules().issues = issues(text);
        self
    }

    pub fn failing(mut self, message: &str) -> Self {
        self.worker.input().replace_failure = Some(message.to_string());
        self
    }

    pub fn send(&mut self, event: Event) {
        for effect in self.controller.event(event) {
            self.dispatch(effect);
        }
    }

    pub fn tick(&mut self, now: u64) {
        self.send(Event::Tick(now));
    }

    pub fn session(&self) -> u64 {
        self.controller.session()
    }

    pub fn press(&mut self, key: Key) {
        let outcome = self
            .overlay
            .as_mut()
            .and_then(State::review_mut)
            .map(|review| review.key(key));
        if let Some(outcome) = outcome {
            self.send(Event::Outcome(outcome));
        }
    }

    pub fn choose(&mut self, option: usize) {
        if let Some(review) = self.overlay.as_mut().and_then(State::review_mut) {
            review.choose(option);
        }
    }

    pub fn run(&mut self) {
        while !self.work.is_empty() {
            let effect = self.work.remove(0);
            if let Some(event) = self.worker.perform(effect) {
                self.send(event);
            }
        }
    }

    pub fn settle(&mut self) {
        self.run();
        self.ui.clear();
    }

    pub fn ui(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.ui)
    }

    pub fn work(&self) -> &[Effect] {
        &self.work
    }

    fn dispatch(&mut self, effect: Effect) {
        match &effect {
            Effect::Show { state, keys } => {
                self.overlay = Some(state.clone());
                self.keys = *keys;
                self.ui.push(effect);
            }
            Effect::Hide => {
                self.overlay = None;
                self.keys = false;
                self.ui.push(effect);
            }
            work => self.work.push(work.clone()),
        }
    }
}
