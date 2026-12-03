use mend_app::popup::{Host, Key, Outcome, State, view::popup};
use mend_core::{Checker, Format};
use rune::{AppSpec, Cx, El, Key as RuneKey, KeyEvent, Tx, col, text};
use rune_theme_opencode::{FAMILIES, FONTS, kit};

const SAMPLE: &str = "I have 25 years and I work with software since 2019. The people is very excited about the new release. Can I make a question? I have a doubt about the API. Yesterday I go to the meetup and I talk with alot of devs.";

const SPELLING: &str = "I apreciate your patience with me. The sentense is not correct but I try to improve every week.";

const DEEP: &str = "I work here since 2019 and the team is very kind with me.\nThe product grew a lot and I learn alot every week.\nYesterday I go to the meetup and I talk with many devs.\nI am working on the cache layer since last month.\nThe people from my team is very patient with my English.\nWe discuss about the roadmap for almost two hours now.\nThere is so much people writing code in this repository.\nI has two years of experience with the Python language.\nCan you explain me how the deploy pipeline work today?\nThe project is more better now than the first version we shipped.\nPlease send the document for me until tomorrow morning.\nI dont know if the test are passing in the CI right now.";

const PARAGRAPH: &str = "I start to work with software in 2016 and I learn alot since then, and the people from my team is very kind with me every day, so I have a doubt about the deploy and I want to make a question about it before the release, because yesterday I go to the meetup and I talk with many devs that use the same stack as us and they told me the project is more better now than the first version we shipped to production last year, and I dont know if the test are passing in the CI right now";

const NAMES: &str =
    "i love radiohead and blackpink, hypeboy is my favorite. michelly sends me ragebait every day.";

const LONG: &str = "I start to work with software in 2016 and I learn alot since then.
The people from my team is very kind with me every day.
I have a doubt about the deploy, can I make a question?
Yesterday I go to the meetup and I talk with many devs.
I has two years of experience with the Python language.
We discuss about the architecture for almost two hours.
I am working here since 2019 and I like very much the team.
Please send the document for me until tomorrow morning.
The project is more better now than the first version.
I dont know if the test are passing in the CI.
Can you explain me how the cache work in this service?
Thanks for the help, I apreciate your patience with me.";

struct Preview {
    state: State,
    dark: bool,
    outcome: Option<String>,
}

impl Host for Preview {
    fn popup_state(&mut self) -> &mut State {
        &mut self.state
    }

    fn outcome(&mut self, outcome: Outcome) {
        self.outcome = note(outcome);
    }
}

fn note(outcome: Outcome) -> Option<String> {
    match outcome {
        Outcome::Continue => None,
        Outcome::Apply(_) => Some("Applied the result".to_string()),
        Outcome::Cancel => Some("Canceled".to_string()),
        Outcome::AddWord(word) => Some(format!("Added {word} to your dictionary")),
    }
}

fn check(input: &str) -> State {
    let issues = Checker::new().check(input, Format::Plain);
    State::checked(input, issues)
}

impl Preview {
    fn new() -> Self {
        Preview {
            state: check(SAMPLE),
            dark: true,
            outcome: None,
        }
    }

    fn scene(&mut self, dark: bool, input: &str) {
        self.dark = dark;
        self.outcome = None;
        self.state = check(input);
    }

    fn focus_on(&mut self, needle: &str) {
        let Some(review) = self.state.review() else {
            return;
        };
        let Some(at) = review.original().find(needle) else {
            return;
        };
        let index = review.changes().iter().position(|change| {
            change.range.start <= at && at < change.range.end.max(change.range.start + 1)
        });
        if let Some(index) = index
            && let Some(review) = self.state.review_mut()
        {
            review.focus_change(index);
        }
    }

    fn focus_first(&mut self) {
        if let Some(review) = self.state.review_mut() {
            review.focus_change(0);
        }
    }

    fn focus_spelling(&mut self) {
        let index = self
            .state
            .review()
            .and_then(|review| review.changes().iter().position(|change| change.spelling));
        if let (Some(index), Some(review)) = (index, self.state.review_mut()) {
            review.focus_change(index);
        }
    }

    fn choose_first(&mut self) {
        if let Some(review) = self.state.review_mut() {
            review.choose(0);
        }
    }
}

fn review_scene(s: &mut Preview) {
    s.scene(true, SAMPLE);
    s.focus_first();
}

fn review_light(s: &mut Preview) {
    s.scene(false, SAMPLE);
    s.focus_first();
}

fn choice_scene(s: &mut Preview) {
    s.scene(true, SAMPLE);
    s.focus_on("doubt");
}

fn choice_light(s: &mut Preview) {
    s.scene(false, SAMPLE);
    s.focus_on("doubt");
}

fn chosen_scene(s: &mut Preview) {
    s.scene(true, SAMPLE);
    s.focus_on("doubt");
    s.choose_first();
}

fn chosen_light(s: &mut Preview) {
    s.scene(false, SAMPLE);
    s.focus_on("doubt");
    s.choose_first();
}

fn spelling_scene(s: &mut Preview) {
    s.scene(true, SPELLING);
    s.focus_spelling();
}

fn spelling_light(s: &mut Preview) {
    s.scene(false, SPELLING);
    s.focus_spelling();
}

fn long_scene(s: &mut Preview) {
    s.scene(true, LONG);
}

fn long_light(s: &mut Preview) {
    s.scene(false, LONG);
}

fn long_deep_scene(s: &mut Preview) {
    s.scene(true, LONG);
    s.focus_on("apreciate");
}

fn long_deep_light(s: &mut Preview) {
    s.scene(false, LONG);
    s.focus_on("apreciate");
}

fn long_middle_scene(s: &mut Preview) {
    s.scene(true, LONG);
    s.focus_on("about the architecture");
}

fn long_middle_light(s: &mut Preview) {
    s.scene(false, LONG);
    s.focus_on("about the architecture");
}

fn long_message_scene(s: &mut Preview) {
    s.scene(true, DEEP);
    s.focus_on("work here");
}

fn long_message_light(s: &mut Preview) {
    s.scene(false, DEEP);
    s.focus_on("work here");
}

fn paragraph_scene(s: &mut Preview) {
    s.scene(true, PARAGRAPH);
    s.focus_on("make a question");
}

fn paragraph_light(s: &mut Preview) {
    s.scene(false, PARAGRAPH);
    s.focus_on("make a question");
}

fn names_scene(s: &mut Preview) {
    s.scene(true, NAMES);
    s.focus_on("radiohead");
}

fn names_light(s: &mut Preview) {
    s.scene(false, NAMES);
    s.focus_on("radiohead");
}

fn no_issues_scene(s: &mut Preview) {
    s.dark = true;
    s.outcome = None;
    s.state = State::NoIssues;
}

fn no_issues_light(s: &mut Preview) {
    s.dark = false;
    s.outcome = None;
    s.state = State::NoIssues;
}

fn checking_scene(s: &mut Preview) {
    s.dark = true;
    s.outcome = None;
    s.state = State::Checking;
}

fn checking_light(s: &mut Preview) {
    s.dark = false;
    s.outcome = None;
    s.state = State::Checking;
}

fn error_scene(s: &mut Preview) {
    s.dark = true;
    s.outcome = None;
    s.state = State::Error("Could not read the selected text".to_string());
}

fn error_light(s: &mut Preview) {
    s.dark = false;
    s.outcome = None;
    s.state = State::Error("Could not read the selected text".to_string());
}

fn digit(text: &str) -> Option<u8> {
    let mut chars = text.chars();
    let digit = chars.next()?.to_digit(10)?;
    if chars.next().is_some() {
        return None;
    }
    Some(digit as u8)
}

fn key_for(event: &KeyEvent) -> Option<Key> {
    Some(match &event.key {
        RuneKey::Enter => Key::Enter,
        RuneKey::Escape => Key::Escape,
        RuneKey::Tab if event.mods.shift => Key::BackTab,
        RuneKey::Tab => Key::Tab,
        RuneKey::Backspace => Key::Backspace,
        RuneKey::Text(typed) if typed == "a" || typed == "A" => Key::AddWord,
        RuneKey::Text(typed) => Key::Digit(digit(typed)?),
        _ => return None,
    })
}

fn on_key(s: &mut Preview, event: &KeyEvent, _: &mut Tx) -> bool {
    let Some(key) = key_for(event) else {
        return false;
    };
    let outcome = match s.state.review_mut() {
        Some(review) => review.key(key),
        None => return false,
    };
    s.outcome = note(outcome);
    true
}

fn view(s: &Preview, _: &mut Cx<Preview>) -> El {
    let k = kit(s.dark);
    let (top, bottom) = if s.dark {
        (k.c.layer_02, k.c.bg_deep)
    } else {
        (k.c.layer_03, k.c.layer_04)
    };
    let mut desk = col()
        .key("desk")
        .w_full()
        .h_full()
        .fill(bottom)
        .gradient(top, bottom)
        .pb(26.0)
        .gap(8.0)
        .items_center()
        .justify_end()
        .child(popup::<Preview>(&s.state, s.dark));
    if let Some(outcome) = &s.outcome {
        desk = desk.child(
            text(outcome.clone())
                .key("outcome")
                .font(k.ty.caption())
                .color(k.c.text_faint),
        );
    }
    desk
}

fn main() {
    rune::run(AppSpec::<Preview> {
        scenes: &[
            ("review", review_scene),
            ("review-light", review_light),
            ("choice", choice_scene),
            ("choice-light", choice_light),
            ("chosen", chosen_scene),
            ("chosen-light", chosen_light),
            ("spelling", spelling_scene),
            ("spelling-light", spelling_light),
            ("long", long_scene),
            ("long-light", long_light),
            ("long-deep", long_deep_scene),
            ("long-deep-light", long_deep_light),
            ("long-middle", long_middle_scene),
            ("long-middle-light", long_middle_light),
            ("long-message", long_message_scene),
            ("long-message-light", long_message_light),
            ("paragraph", paragraph_scene),
            ("paragraph-light", paragraph_light),
            ("names", names_scene),
            ("names-light", names_light),
            ("no-issues", no_issues_scene),
            ("no-issues-light", no_issues_light),
            ("checking", checking_scene),
            ("checking-light", checking_light),
            ("error", error_scene),
            ("error-light", error_light),
        ],
        fonts: FONTS,
        families: FAMILIES,
        on_key: Some(on_key),
        ..AppSpec::new("Mend review popup", (760.0, 520.0), Preview::new, view)
    });
}
