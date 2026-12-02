use std::sync::mpsc::Sender;

use rune::{
    Align, ConfiguredOverlay, ContentSizing, Cx, DisplayTarget, El, KeyEvent, KeyPolicy,
    OverlayInput, OverlayLevel, OverlayOptions, OverlayPlacement, OverlaySpec, ScreenEdge, Tx, col,
};

use crate::controller::Event;
use crate::popup::{Host, Key, State, view::popup};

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
        .h_full()
        .items_center()
        .justify_end()
        .pb(MARGIN)
        .child(popup::<Card>(&card.state, dark))
}

pub fn key(card: &mut Card, event: &KeyEvent, _: &mut Tx) -> bool {
    let Some(key) = translate(event) else {
        return false;
    };
    let outcome = match card.state.review_mut() {
        Some(review) => review.key(key),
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
    OverlaySpec::new("mend-popup", (WIDTH, HEIGHT), view)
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
            input: OverlayInput::None,
            keys: KeyPolicy::Exclusive,
            exclude_from_capture: false,
            prewarm: true,
            xwayland_input: false,
        })
        .sizing(ContentSizing::Fixed)
        .on_key(key)
        .on_availability(available)
}

fn available(_card: &mut Card, availability: rune::Availability, _: &mut Tx) {
    eprintln!("mend: popup {availability:?}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Key as Rune, KeyEvent, Mods};

    fn press(key: Rune) -> Option<Key> {
        translate(&KeyEvent {
            key,
            mods: Mods::default(),
        })
    }

    fn typed(text: &str) -> Option<Key> {
        press(Rune::Text(text.to_string()))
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
    fn other_keys_are_left_to_the_app_under_the_popup() {
        assert_eq!(press(Rune::Function(5)), None);
        assert_eq!(press(Rune::Left), None);
    }
}
