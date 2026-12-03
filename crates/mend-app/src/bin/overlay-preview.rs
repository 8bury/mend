use std::sync::mpsc::channel;

use mend_app::overlay::{self, Card};
use mend_app::popup::State;
use mend_core::{Checker, Format};
use rune::{App, AppSpec, RunOptions, WindowOptions, WindowSpec, run_windows_with};

const SAMPLE: &str = "I have 25 years and I work with software since 2019. The people is very excited about the new release. Can I make a question? I have a doubt about the API.";

fn card() -> Card {
    let (press, _) = channel();
    Card::new(press)
}

fn checked(text: &str) -> State {
    State::checked(text, Checker::new().check(text, Format::Plain))
}

fn review(card: &mut Card) {
    card.state = checked(SAMPLE);
}

fn checking(card: &mut Card) {
    card.state = State::Checking;
}

fn no_issues(card: &mut Card) {
    card.state = State::NoIssues;
}

fn error(card: &mut Card) {
    card.state = State::Error("Select some text first".to_string());
}

fn main() {
    let spec = AppSpec {
        scenes: &[
            ("review", review),
            ("checking", checking),
            ("no-issues", no_issues),
            ("error", error),
        ],
        ..AppSpec::new(
            "Mend popup overlay",
            (overlay::WIDTH, overlay::HEIGHT),
            card,
            overlay::view,
        )
    };
    run_windows_with(RunOptions { accessory: true }, move |_| {
        vec![
            WindowSpec::from_app("overlay", App::new(spec)).options(WindowOptions {
                transparent: true,
                ..Default::default()
            }),
        ]
    });
}
