use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, Sender, channel};

use mend_core::history::Entry;
use mend_core::{Issue, Options};

use crate::controller::{Attempt, Effect, Event};

const CRASHED: &str = "the checker stopped working, try the check again";
const UNAVAILABLE: &str = "the checker could not start, reopen Mend";

pub trait Input {
    type Held;

    fn capture(&mut self) -> Result<(String, Self::Held), String>;
    fn replace(&mut self, held: Self::Held, text: &str) -> Result<(), String>;
    fn cancel(&mut self, held: Self::Held);
    fn keep(&mut self, _text: &str) -> bool {
        false
    }
}

pub trait Rules {
    fn check(&mut self, text: &str) -> Vec<Issue>;
    fn add_word(&mut self, word: &str) -> Result<(), String>;
    fn attempt(&mut self, text: &str) -> Attempt;
    fn reconfigure(&mut self, options: Options);
    fn record(&mut self, _entry: &Entry) {}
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
            Effect::Capture(session) => Some(Event::Captured(session, self.capture())),
            Effect::Check(session) => Some(Event::Checked(session, self.check())),
            Effect::AddWord(session, word) => Some(Event::Rechecked(session, self.add_word(&word))),
            Effect::Replace(session, text) => Some(Event::Applied(session, self.replace(&text))),
            Effect::Try(text) => Some(Event::Tried(self.rules.attempt(&text))),
            Effect::Reconfigure(options) => {
                self.rules.reconfigure(options);
                None
            }
            Effect::Record(entry) => {
                self.rules.record(&entry);
                None
            }
            Effect::Release => {
                self.release();
                Some(Event::Released)
            }
            Effect::Show { .. } | Effect::Hide => None,
        }
    }

    fn capture(&mut self) -> Result<String, String> {
        self.release();
        let (text, held) = self.input.capture()?;
        self.selection = Some((text.clone(), held));
        Ok(text)
    }

    fn release(&mut self) {
        if let Some((_, held)) = self.selection.take() {
            self.input.cancel(held);
        }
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
        let Err(message) = self.input.replace(held, text) else {
            return Ok(());
        };
        if self.input.keep(text) {
            return Err(format!(
                "{message}. Your corrected text is on the clipboard"
            ));
        }
        Err(message)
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
    let report = events.clone();
    let running = std::thread::Builder::new()
        .name("mend-worker".to_string())
        .spawn(move || run(input, build, events, jobs));
    if let Err(error) = running {
        let _ = report.send(Event::Unavailable(format!("{UNAVAILABLE} ({error})")));
    }
    effects
}

fn run<I, R>(input: I, build: impl FnOnce() -> R, events: Sender<Event>, jobs: Receiver<Effect>)
where
    I: Input,
    R: Rules,
{
    let Ok(rules) = catch_unwind(AssertUnwindSafe(build)) else {
        let _ = events.send(Event::Unavailable(UNAVAILABLE.to_string()));
        return;
    };
    let mut worker = Worker::new(input, rules);
    while let Ok(effect) = jobs.recv() {
        let event = match catch_unwind(AssertUnwindSafe(|| worker.perform(effect))) {
            Ok(event) => event,
            Err(_) => Some(Event::Failed(CRASHED.to_string())),
        };
        if let Some(event) = event
            && events.send(event).is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeInput, FakeRules};
    use std::time::Duration;

    const LIMIT: Duration = Duration::from_secs(10);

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
            worker.perform(Effect::Capture(1)),
            Some(Event::Captured(1, Ok("teh cat".to_string())))
        );
        assert_eq!(
            worker.perform(Effect::Replace(1, "the cat".to_string())),
            Some(Event::Applied(1, Ok(())))
        );
        assert_eq!(
            worker.input.replaced,
            vec![("teh cat".to_string(), "the cat".to_string())]
        );
        assert_eq!(worker.perform(Effect::Release), Some(Event::Released));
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
        worker.perform(Effect::Capture(7));
        assert_eq!(
            worker.perform(Effect::Check(7)),
            Some(Event::Checked(7, Vec::new()))
        );
        assert_eq!(worker.perform(Effect::Release), Some(Event::Released));
        assert_eq!(worker.input.cancelled, vec!["teh cat".to_string()]);
    }

    #[test]
    fn a_release_answers_even_when_nothing_is_held() {
        let mut worker = Worker::new(FakeInput::default(), FakeRules::default());
        assert_eq!(worker.perform(Effect::Release), Some(Event::Released));
        assert!(worker.input.cancelled.is_empty());
    }

    #[test]
    fn a_new_capture_hands_back_the_selection_it_replaces() {
        let mut worker = Worker::new(
            FakeInput {
                captures: vec![Ok("teh cat".to_string()), Ok("teh dog".to_string())],
                ..FakeInput::default()
            },
            FakeRules::default(),
        );
        worker.perform(Effect::Capture(1));
        worker.perform(Effect::Capture(2));
        assert_eq!(
            worker.input.cancelled,
            vec!["teh cat".to_string()],
            "the abandoned selection is put back before the new capture"
        );
        assert_eq!(worker.perform(Effect::Release), Some(Event::Released));
        assert_eq!(
            worker.input.cancelled,
            vec!["teh cat".to_string(), "teh dog".to_string()],
            "the selection in use is released once"
        );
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
            worker.perform(Effect::Capture(3)),
            Some(Event::Captured(
                3,
                Err("Select some text first".to_string())
            ))
        );
    }

    #[test]
    fn a_failed_paste_keeps_the_corrected_text_when_the_input_layer_can() {
        let mut worker = Worker::new(
            FakeInput {
                captures: vec![Ok("teh cat".to_string())],
                replace_failure: Some(
                    "the selected text changed, so nothing was replaced".to_string(),
                ),
                ..FakeInput::default()
            },
            FakeRules::default(),
        );
        worker.perform(Effect::Capture(1));
        let event = worker.perform(Effect::Replace(1, "the cat".to_string()));
        let Some(Event::Applied(_, Err(message))) = event else {
            panic!("the paste fails: {event:?}")
        };
        assert!(message.contains("clipboard"), "{message}");
        assert_eq!(worker.input.kept, vec!["the cat".to_string()]);
    }

    #[test]
    fn a_panicking_check_reports_a_failure_and_the_worker_keeps_working() {
        let (events, inbox) = channel::<Event>();
        let rules = FakeRules {
            panic: true,
            ..FakeRules::default()
        };
        let input = FakeInput {
            captures: vec![Ok("teh cat".to_string()), Ok("teh cat".to_string())],
            ..FakeInput::default()
        };
        let jobs = spawn(input, move || rules, events);
        jobs.send(Effect::Capture(1))
            .expect("the worker takes the job");
        assert_eq!(
            inbox.recv_timeout(LIMIT),
            Ok(Event::Captured(1, Ok("teh cat".to_string())))
        );
        jobs.send(Effect::Check(1))
            .expect("the worker takes the job");
        assert_eq!(
            inbox.recv_timeout(LIMIT),
            Ok(Event::Failed(CRASHED.to_string()))
        );
        jobs.send(Effect::Capture(2))
            .expect("the worker is still there");
        assert_eq!(
            inbox.recv_timeout(LIMIT),
            Ok(Event::Captured(2, Ok("teh cat".to_string())))
        );
    }

    #[test]
    fn a_checker_that_cannot_start_reports_a_failure() {
        let (events, inbox) = channel::<Event>();
        spawn(
            FakeInput::default(),
            || -> FakeRules { panic!("the checker is broken") },
            events,
        );
        assert_eq!(
            inbox.recv_timeout(LIMIT),
            Ok(Event::Unavailable(UNAVAILABLE.to_string()))
        );
    }
}
