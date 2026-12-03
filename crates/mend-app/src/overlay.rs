use std::sync::mpsc::Sender;

use rune::{
    Align, ConfiguredOverlay, ContentSizing, Cx, DisplayTarget, El, KeyEvent, KeyPolicy,
    OverlayInput, OverlayLevel, OverlayOptions, OverlayPlacement, OverlaySpec, ScreenEdge, Tx, col,
};

use crate::controller::Event;
use crate::popup::{Host, Key, Outcome, State, view::popup};

pub const WIDTH: f32 = 600.0;
pub const HEIGHT: f32 = 360.0;
const MARGIN: f32 = 16.0;

pub struct Card {
    pub state: State,
    press: Sender<Event>,
}

impl Card {
    pub fn new(press: Sender<Event>) -> Self {
        Card {
            state: State::Checking,
            press,
        }
    }
}

impl Host for Card {
    fn popup_state(&mut self) -> &mut State {
        &mut self.state
    }

    fn outcome(&mut self, outcome: crate::popup::Outcome) {
        let _ = self.press.send(Event::Outcome(outcome));
    }
}

pub fn view(card: &Card, cx: &mut Cx<Card>) -> El {
    let dark = cx.system_dark();
    col()
        .key("mend-overlay")
        .w_full()
        .items_center()
        .justify_end()
        .padding(MARGIN)
        .child(popup::<Card>(&card.state, dark).shrink().min_h(0.0).hit())
}

pub fn key(card: &mut Card, event: &KeyEvent, _: &mut Tx) -> bool {
    let Some(key) = translate(event) else {
        return false;
    };
    let outcome = match card.state.review_mut() {
        Some(review) => review.key(key),
        None if key == Key::Escape => Outcome::Cancel,
        None => return false,
    };
    let _ = card.press.send(Event::Outcome(outcome));
    true
}

fn translate(event: &KeyEvent) -> Option<Key> {
    use rune::Key as Rune;
    Some(match &event.key {
        Rune::Enter => Key::Enter,
        Rune::Escape => Key::Escape,
        Rune::Tab if event.mods.shift => Key::BackTab,
        Rune::Tab => Key::Tab,
        Rune::Backspace => Key::Backspace,
        Rune::Text(typed) if typed.eq_ignore_ascii_case("a") => Key::AddWord,
        Rune::Text(typed) => Key::Digit(digit(typed)?),
        _ => return None,
    })
}

fn digit(text: &str) -> Option<u8> {
    let mut chars = text.chars();
    let digit = chars.next()?.to_digit(10)?;
    if chars.next().is_some() {
        return None;
    }
    Some(digit as u8)
}

pub fn hidden(card: &mut Card, _: &mut Tx) {
    let _ = card.press.send(Event::Hidden);
}

pub fn spec() -> ConfiguredOverlay<Card> {
    let overlay = OverlaySpec::new("mend-popup", (WIDTH, HEIGHT), view)
        .options(OverlayOptions {
            display: DisplayTarget::UnderPointer,
            follow_pointer: false,
            placement: Some(OverlayPlacement::Edge {
                edge: ScreenEdge::Bottom,
                margin: MARGIN,
                align: Align::Center,
                inset: 0.0,
            }),
            level: OverlayLevel::AboveOverlays,
            input: OverlayInput::Regions,
            keys: KeyPolicy::Exclusive,
            exclude_from_capture: false,
            prewarm: true,
            xwayland_input: false,
        })
        .sizing(if cfg!(target_os = "linux") {
            ContentSizing::Fixed
        } else {
            ContentSizing::FitHeight
        });
    #[cfg(target_os = "windows")]
    let overlay = overlay.release_gpu_when_hidden();
    overlay.on_key(key).on_availability(available)
}

fn available(_card: &mut Card, availability: rune::Availability, _: &mut Tx) {
    eprintln!("mend: popup {availability:?}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    use mend_core::{Checker, Format};
    use rune::{Env, Key as Rune, KeyEvent, Mods, Runtime, col};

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

    fn press(key: Rune) -> Option<Key> {
        translate(&KeyEvent {
            key,
            mods: Mods::default(),
        })
    }

    fn typed(text: &str) -> Option<Key> {
        press(Rune::Text(text.to_string()))
    }

    fn carded(text: &str) -> (Card, std::sync::mpsc::Receiver<Event>) {
        let (press, events) = channel();
        let mut card = Card::new(press);
        card.state = State::checked(text, Checker::new().check(text, Format::Plain));
        (card, events)
    }

    fn embedded(card: &Card, cx: &mut Cx<Card>) -> El {
        col().w_full().h_full().items_center().child(view(card, cx))
    }

    #[test]
    fn the_review_keys_map_to_the_popup_keys() {
        assert_eq!(press(Rune::Enter), Some(Key::Enter));
        assert_eq!(press(Rune::Escape), Some(Key::Escape));
        assert_eq!(press(Rune::Tab), Some(Key::Tab));
        assert_eq!(press(Rune::Backspace), Some(Key::Backspace));
        assert_eq!(
            translate(&KeyEvent {
                key: Rune::Tab,
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                }
            }),
            Some(Key::BackTab)
        );
    }

    #[test]
    fn digits_choose_an_option_and_a_adds_a_word() {
        assert_eq!(typed("1"), Some(Key::Digit(1)));
        assert_eq!(typed("7"), Some(Key::Digit(7)));
        assert_eq!(typed("0"), Some(Key::Digit(0)));
        assert_eq!(typed("a"), Some(Key::AddWord));
        assert_eq!(typed("A"), Some(Key::AddWord));
        assert_eq!(typed("11"), None);
        assert_eq!(typed("q"), None);
        assert_eq!(typed(" "), None);
    }

    #[test]
    fn escape_on_a_card_without_a_review_cancels_the_check() {
        for state in [
            State::Checking,
            State::NoIssues,
            State::Error("the checker stopped".to_string()),
        ] {
            let (press, events) = channel();
            let mut card = Card::new(press);
            card.state = state;
            let mut tx = Tx::default();
            assert!(key(
                &mut card,
                &KeyEvent {
                    key: Rune::Escape,
                    mods: Mods::default()
                },
                &mut tx
            ));
            assert_eq!(events.try_recv(), Ok(Event::Outcome(Outcome::Cancel)));
        }
    }

    #[test]
    fn keys_other_than_escape_on_a_card_without_a_review_are_left_alone() {
        let (press, events) = channel();
        let mut card = Card::new(press);
        let mut tx = Tx::default();
        for key in [Rune::Enter, Rune::Tab, Rune::Backspace] {
            assert!(!key_on(&mut card, &key, &mut tx));
            assert!(events.try_recv().is_err(), "{key:?}");
        }
    }

    fn key_on(card: &mut Card, pressed: &Rune, tx: &mut Tx) -> bool {
        key(
            card,
            &KeyEvent {
                key: pressed.clone(),
                mods: Mods::default(),
            },
            tx,
        )
    }

    #[test]
    fn other_keys_are_left_to_the_app_under_the_popup() {
        assert_eq!(press(Rune::Function(5)), None);
        assert_eq!(press(Rune::Left), None);
    }

    #[test]
    fn only_the_card_area_takes_the_pointer() {
        assert_eq!(spec().options.input, OverlayInput::Regions);
    }

    #[test]
    fn clicking_an_option_chip_through_the_overlay_chooses_it() {
        let (card, events) = carded("I have a doubt about the API.");
        let mut rt = Runtime::new(card, view, (WIDTH, HEIGHT), Env::new(true, 2.0));
        rt.frame(0.0);
        let (x, y) = rt.find("chip-1").expect("the second option has a chip");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        let review = rt.state.state.review().expect("still a review");
        assert_eq!(review.changes()[0].choice, crate::popup::Choice::Option(1));
        assert_eq!(
            review.result_text(),
            "I have a quick question about the API."
        );
        assert!(
            events.try_recv().is_err(),
            "a chip press stays inside the card"
        );
    }

    #[test]
    fn the_overlay_sizes_itself_to_the_card() {
        let (card, _events) = carded(LONG);
        let mut rt = Runtime::new(card, embedded, (WIDTH, 2400.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let ([_, _, _, height], _) = rt.presented("mend-overlay").expect("the overlay lays out");
        assert!(
            height < 2400.0,
            "the overlay follows its card, not the window: {height}"
        );
        let ([_, _, _, card], _) = rt.presented("mend-popup").expect("the card lays out");
        assert!(
            height >= card + 2.0 * MARGIN - 1.0,
            "the card brings its own room: {height} {card}"
        );
        assert!(
            height <= card + 2.0 * MARGIN + 1.0,
            "and nothing more: {height} {card}"
        );
    }

    #[test]
    fn a_long_review_on_a_short_surface_scrolls_instead_of_running_off_the_top() {
        for height in [300.0_f32, 240.0, 200.0] {
            let (card, _events) = carded(LONG);
            let mut rt = Runtime::new(card, view, (WIDTH, height), Env::new(true, 2.0));
            rt.frame(0.0);
            let ([_, top, _, card_h], _) = rt.presented("mend-popup").expect("the card lays out");
            assert!(top >= 0.0, "the header stays on screen at {height}: {top}");
            assert!(
                top + card_h <= height,
                "the card ends inside the surface at {height}: {}",
                top + card_h
            );
            let ([_, _, _, body], _) = rt.presented("mend-body").expect("the body draws");
            let ([_, _, _, text], _) = rt.presented("mend-text").expect("the text draws");
            assert!(
                body <= text,
                "the body scrolls its text instead of growing the card at {height}: {body} {text}"
            );
            let ([_, chip_y, _, chip_h], _) = rt.presented("chip-keep").expect("the chips draw");
            assert!(
                chip_y + chip_h <= top + card_h,
                "the chips stay inside the card at {height}: {} in {}",
                chip_y + chip_h,
                top + card_h
            );
        }
    }

    #[test]
    fn the_tallest_review_keeps_its_header_inside_the_window() {
        let (card, _events) = carded(LONG);
        let mut rt = Runtime::new(card, view, (WIDTH, HEIGHT), Env::new(true, 2.0));
        rt.frame(0.0);
        let ([_, top, _, height], _) = rt.presented("mend-popup").expect("the card lays out");
        assert!(top >= 0.0, "the header is not pushed off the top: {top}");
        assert!(
            top + height <= HEIGHT,
            "the card ends inside the window: {} {HEIGHT}",
            top + height
        );
    }
}
