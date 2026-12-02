use std::sync::mpsc::{Sender, channel};

use mend_core::{Issue, Options};

use crate::controller::{Attempt, Effect, Event};

pub trait Input {
    type Held;

    fn capture(&mut self) -> Result<(String, Self::Held), String>;
    fn replace(&mut self, held: Self::Held, text: &str) -> Result<(), String>;
    fn cancel(&mut self, held: Self::Held);
}

pub trait Rules {
    fn check(&mut self, text: &str) -> Vec<Issue>;
    fn add_word(&mut self, word: &str) -> Result<(), String>;
    fn attempt(&mut self, text: &str) -> Attempt;
    fn reconfigure(&mut self, options: Options);
}

pub struct Worker<I: Input, R: Rules> {
    input: I,
    rules: R,
    selection: Option<(String, I::Held)>,
}

impl<I: Input, R: Rules> Worker<I, R> {
    pub fn new(input: I, rules: R) -> Self {
        Worker {
            input,
            rules,
            selection: None,
        }
    }

    pub fn input(&mut self) -> &mut I {
        &mut self.input
    }

    pub fn rules(&mut self) -> &mut R {
        &mut self.rules
    }

    pub fn perform(&mut self, effect: Effect) -> Option<Event> {
        match effect {
            Effect::Capture => Some(Event::Captured(self.capture())),
            Effect::Check => Some(Event::Checked(self.check())),
            Effect::AddWord(word) => Some(Event::Rechecked(self.add_word(&word))),
            Effect::Replace(text) => Some(Event::Applied(self.replace(&text))),
            Effect::Try(text) => Some(Event::Tried(self.rules.attempt(&text))),
            Effect::Reconfigure(options) => {
                self.rules.reconfigure(options);
                None
            }
            Effect::Release => {
                if let Some((_, held)) = self.selection.take() {
                    self.input.cancel(held);
                }
                None
            }
            Effect::Show { .. } | Effect::Hide => None,
        }
    }

    fn capture(&mut self) -> Result<String, String> {
        let (text, held) = self.input.capture()?;
        self.selection = Some((text.clone(), held));
        Ok(text)
    }

    fn check(&mut self) -> Vec<Issue> {
        let text = match &self.selection {
            Some((text, _)) => text.clone(),
            None => return Vec::new(),
        };
        self.rules.check(&text)
    }

    fn add_word(&mut self, word: &str) -> Result<Vec<Issue>, String> {
        self.rules.add_word(word)?;
        Ok(self.check())
    }

    fn replace(&mut self, text: &str) -> Result<(), String> {
        let Some((_, held)) = self.selection.take() else {
            return Ok(());
        };
        self.input.replace(held, text)
    }
}

pub fn spawn<I, R>(
    input: I,
    build: impl FnOnce() -> R + Send + 'static,
    events: Sender<Event>,
) -> Sender<Effect>
where
    I: Input + Send + 'static,
    R: Rules + Send + 'static,
    I::Held: Send + 'static,
{
    let (effects, jobs) = channel::<Effect>();
    std::thread::Builder::new()
        .name("mend-worker".to_string())
        .spawn(move || {
            let mut worker = Worker::new(input, build());
            while let Ok(effect) = jobs.recv() {
                if let Some(event) = worker.perform(effect)
                    && events.send(event).is_err()
                {
                    break;
                }
            }
        })
        .expect("the worker thread starts");
    effects
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeInput, FakeRules};

    #[test]
    fn replacing_takes_the_selection_out_of_the_worker() {
        let mut worker = Worker::new(
            FakeInput {
                captures: vec![Ok("teh cat".to_string())],
                ..FakeInput::default()
            },
            FakeRules::default(),
        );
        assert_eq!(
            worker.perform(Effect::Capture),
            Some(Event::Captured(Ok("teh cat".to_string())))
        );
        assert_eq!(
            worker.perform(Effect::Replace("the cat".to_string())),
            Some(Event::Applied(Ok(())))
        );
        assert_eq!(
            worker.input.replaced,
            vec![("teh cat".to_string(), "the cat".to_string())]
        );
        assert_eq!(worker.perform(Effect::Release), None);
        assert!(
            worker.input.cancelled.is_empty(),
            "the selection is gone after a replace"
        );
    }

    #[test]
    fn a_captured_selection_is_checked_and_released_on_cancel() {
        let mut worker = Worker::new(
            FakeInput {
                captures: vec![Ok("teh cat".to_string())],
                ..FakeInput::default()
            },
            FakeRules::default(),
        );
        worker.perform(Effect::Capture);
        assert_eq!(
            worker.perform(Effect::Check),
            Some(Event::Checked(Vec::new()))
        );
        assert_eq!(worker.perform(Effect::Release), None);
        assert_eq!(worker.input.cancelled, vec!["teh cat".to_string()]);
    }

    #[test]
    fn a_capture_error_reaches_the_controller() {
        let mut worker = Worker::new(
            FakeInput {
                captures: vec![Err("Select some text first".to_string())],
                ..FakeInput::default()
            },
            FakeRules::default(),
        );
        assert_eq!(
            worker.perform(Effect::Capture),
            Some(Event::Captured(Err("Select some text first".to_string())))
        );
    }
}
