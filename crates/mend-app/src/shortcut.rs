use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::{AppHandle, Shortcut, ShortcutError, ShortcutId, Tx};

use crate::controller::Event;
use crate::shell::Shell;

pub const DEFAULT: &str = mend_core::settings::DEFAULT_SHORTCUT;

pub const BIND: &str = "bind = CTRL ALT, M, global, app.mend:check-selection";

const NAME: &str = "check-selection";
const DESCRIPTION: &str = "Check the selected text with Mend";
const POISONED: &str = "the shortcut state is poisoned";
const RETRY_FIRST: Duration = Duration::from_secs(15);
const RETRY_LONGEST: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    App,
    Hyprland,
    Desktop,
}

pub fn owner() -> Owner {
    if !cfg!(target_os = "linux") || !wayland() {
        return Owner::App;
    }
    if set("HYPRLAND_INSTANCE_SIGNATURE") {
        Owner::Hyprland
    } else {
        Owner::Desktop
    }
}

fn wayland() -> bool {
    match std::env::var("XDG_SESSION_TYPE")
        .ok()
        .as_deref()
        .map(str::trim)
    {
        Some(kind) if kind.eq_ignore_ascii_case("wayland") => true,
        Some(kind) if kind.eq_ignore_ascii_case("x11") => false,
        _ => set("WAYLAND_DISPLAY"),
    }
}

fn set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

fn retryable(error: &ShortcutError) -> bool {
    matches!(
        error,
        ShortcutError::Unsupported | ShortcutError::Backend(_) | ShortcutError::NotRunning
    )
}

fn retry_delay(attempts: u32) -> Duration {
    let doublings = attempts.saturating_sub(1).min(8);
    (RETRY_FIRST * 2u32.saturating_pow(doublings)).min(RETRY_LONGEST)
}

pub fn parse(accelerator: &str) -> Shortcut {
    accelerator
        .parse()
        .unwrap_or_else(|_| DEFAULT.parse().expect("the default chord parses"))
}

pub fn chord(shortcut: &Shortcut) -> String {
    let keycaps = shortcut.keycaps();
    if cfg!(target_os = "macos") {
        keycaps.concat()
    } else {
        keycaps.join("+")
    }
}

pub fn types_characters(shortcut: &Shortcut) -> bool {
    let mods = shortcut.modifiers();
    mods.alt && !mods.ctrl && !mods.logo
}

pub fn typing_words(shortcut: &Shortcut) -> String {
    format!(
        "{} types characters in other apps. Add ⌘ or ⌃.",
        chord(shortcut)
    )
}

pub trait Keys: Send + Sync {
    fn shortcut(&self) -> Shortcut;
    fn install(&self) -> Result<(), String>;
    fn change(&self, next: &Shortcut) -> Result<(), String>;
    fn problem(&self) -> Option<String> {
        None
    }
    fn resolved(&self) -> bool {
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Start {
    Spawn,
    Registered,
    Waiting(Option<String>),
    Refused(String),
}

#[derive(Debug, Default)]
struct State {
    registered: Option<ShortcutId>,
    running: bool,
    refused: Option<String>,
    waiting: Option<String>,
    attempts: u32,
    due: Option<Instant>,
}

impl State {
    fn begin(&mut self, now: Instant) -> Start {
        if self.registered.is_some() {
            return Start::Registered;
        }
        if let Some(refused) = &self.refused {
            return Start::Refused(refused.clone());
        }
        if self.running || self.due.is_some_and(|due| now < due) {
            return Start::Waiting(self.waiting.clone());
        }
        self.running = true;
        Start::Spawn
    }

    fn started(&mut self, id: ShortcutId) -> Option<ShortcutId> {
        self.running = false;
        self.waiting = None;
        self.attempts = 0;
        self.due = None;
        if self.registered.is_some() {
            return Some(id);
        }
        self.registered = Some(id);
        None
    }

    fn failed(&mut self, error: &ShortcutError, now: Instant) {
        self.running = false;
        self.defer(error.to_string(), now, retryable(error));
    }

    fn broken(&mut self, message: String, now: Instant) {
        self.running = false;
        self.defer(message, now, true);
    }

    fn defer(&mut self, message: String, now: Instant, retry: bool) {
        if self.registered.is_some() {
            return;
        }
        if retry {
            self.attempts = self.attempts.saturating_add(1);
            self.due = Some(now + retry_delay(self.attempts));
            self.waiting = Some(message);
            return;
        }
        if self.refused.is_none() {
            self.refused = Some(message);
        }
        self.waiting = None;
        self.due = None;
    }

    fn reopen(&mut self) {
        self.refused = None;
        self.waiting = None;
        self.attempts = 0;
        self.due = None;
    }

    fn replaced(&mut self, id: ShortcutId) -> Option<ShortcutId> {
        self.reopen();
        self.registered.replace(id)
    }

    fn problem(&self) -> Option<String> {
        if self.registered.is_some() {
            return None;
        }
        self.refused.clone()
    }

    fn resolved(&self) -> bool {
        !self.running && (self.registered.is_some() || self.refused.is_some() || self.due.is_some())
    }
}

pub struct Live {
    handle: AppHandle<Shell>,
    press: Sender<Event>,
    current: Mutex<Shortcut>,
    state: Arc<Mutex<State>>,
}

impl Live {
    pub fn new(handle: AppHandle<Shell>, press: Sender<Event>, shortcut: Shortcut) -> Self {
        Live {
            handle,
            press,
            current: Mutex::new(shortcut),
            state: Arc::new(Mutex::new(State::default())),
        }
    }

    fn register(&self, shortcut: &Shortcut) -> Result<ShortcutId, ShortcutError> {
        register(&self.handle, &self.press, shortcut)
    }

    fn unregister(&self, id: ShortcutId) {
        let _ = self.handle.unregister_shortcut(id);
    }

    #[cfg(target_os = "windows")]
    fn replace(&self, state: &mut State, next: &Shortcut) -> Result<(), String> {
        let before = self.shortcut();
        if let Some(previous) = state.registered.take() {
            self.unregister(previous);
        }
        match self.register(next) {
            Ok(id) => {
                state.replaced(id);
                Ok(())
            }
            Err(error) => {
                let message = error.to_string();
                if let Ok(id) = self.register(&before) {
                    state.replaced(id);
                } else {
                    state.refused = Some(message.clone());
                }
                Err(message)
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn replace(&self, state: &mut State, next: &Shortcut) -> Result<(), String> {
        let id = self.register(next).map_err(|error| error.to_string())?;
        if let Some(previous) = state.replaced(id) {
            self.unregister(previous);
        }
        Ok(())
    }
}

fn register(
    handle: &AppHandle<Shell>,
    press: &Sender<Event>,
    shortcut: &Shortcut,
) -> Result<ShortcutId, ShortcutError> {
    let press = press.clone();
    let wake = handle.clone();
    handle.register_shortcut_named(
        shortcut.clone(),
        NAME,
        DESCRIPTION,
        move |_: &mut Shell, _: &mut Tx| {
            let _ = press.send(Event::Trigger);
            wake.wake();
        },
    )
}

impl Keys for Live {
    fn shortcut(&self) -> Shortcut {
        self.current
            .lock()
            .map(|current| current.clone())
            .unwrap_or_else(|_| parse(DEFAULT))
    }

    fn install(&self) -> Result<(), String> {
        let mut state = self.state.lock().map_err(|_| POISONED.to_string())?;
        let now = Instant::now();
        match state.begin(now) {
            Start::Registered => Ok(()),
            Start::Refused(message) => Err(message),
            Start::Waiting(problem) => problem.map_or(Ok(()), Err),
            Start::Spawn => {
                let shortcut = self.shortcut();
                let handle = self.handle.clone();
                let press = self.press.clone();
                let shared = self.state.clone();
                let worker = handle.clone();
                let spawned = std::thread::Builder::new()
                    .name("mend-shortcut".to_string())
                    .spawn(move || {
                        let result = register(&handle, &press, &shortcut);
                        if let Ok(mut state) = shared.lock() {
                            match result {
                                Ok(id) => {
                                    if let Some(stale) = state.started(id) {
                                        let _ = handle.unregister_shortcut(stale);
                                    }
                                }
                                Err(error) => state.failed(&error, Instant::now()),
                            }
                        }
                        worker.wake();
                    });
                match spawned {
                    Ok(_) => Ok(()),
                    Err(error) => {
                        let message = format!("the shortcut could not be started: {error}");
                        state.broken(message.clone(), now);
                        Err(message)
                    }
                }
            }
        }
    }

    fn change(&self, next: &Shortcut) -> Result<(), String> {
        {
            let mut state = self.state.lock().map_err(|_| POISONED.to_string())?;
            self.replace(&mut state, next)?;
        }
        if let Ok(mut current) = self.current.lock() {
            *current = next.clone();
        }
        Ok(())
    }

    fn problem(&self) -> Option<String> {
        self.state.lock().ok().and_then(|state| state.problem())
    }

    fn resolved(&self) -> bool {
        self.state
            .lock()
            .map(|state| state.resolved())
            .unwrap_or(true)
    }
}

pub struct Fixed {
    current: Mutex<Shortcut>,
}

impl Fixed {
    pub fn new(accelerator: &str) -> Self {
        Fixed {
            current: Mutex::new(parse(accelerator)),
        }
    }
}

impl Default for Fixed {
    fn default() -> Self {
        Fixed::new(DEFAULT)
    }
}

impl Keys for Fixed {
    fn shortcut(&self) -> Shortcut {
        self.current
            .lock()
            .map(|current| current.clone())
            .unwrap_or_else(|_| parse(DEFAULT))
    }

    fn install(&self) -> Result<(), String> {
        Ok(())
    }

    fn change(&self, next: &Shortcut) -> Result<(), String> {
        if let Ok(mut current) = self.current.lock() {
            *current = next.clone();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_chord_parses_and_has_keycaps() {
        let shortcut = parse(DEFAULT);
        assert!(!shortcut.keycaps().is_empty());
        assert_eq!(parse("not a chord"), shortcut);
    }

    #[test]
    fn a_fixed_registry_remembers_its_chord() {
        let keys = Fixed::new("ctrl+shift+k");
        assert_eq!(keys.shortcut(), parse("ctrl+shift+k"));
        keys.change(&parse("ctrl+alt+j"))
            .expect("a fixed registry accepts a change");
        assert_eq!(keys.shortcut(), parse("ctrl+alt+j"));
    }

    #[test]
    fn the_chord_reads_as_keys_not_as_an_accelerator() {
        let chord = chord(&parse("ctrl+alt+m"));
        assert!(
            !chord.contains("ctrl"),
            "{chord} is not the raw accelerator"
        );
        if cfg!(target_os = "macos") {
            assert_eq!(chord, "⌃⌥M");
        } else {
            assert_eq!(chord, "Ctrl+Alt+M");
        }
    }

    #[test]
    fn an_option_only_chord_types_characters() {
        assert!(types_characters(&parse("alt+e")));
        assert!(types_characters(&parse("alt+shift+e")));
        assert!(!types_characters(&parse("alt+super+e")));
        assert!(!types_characters(&parse("ctrl+alt+e")));
        assert!(!types_characters(&parse("super+e")));
        assert!(!types_characters(&parse("ctrl+shift+k")));
        assert!(!types_characters(&parse("f9")));
    }

    #[test]
    fn an_option_only_chord_says_what_to_add() {
        let words = typing_words(&parse("alt+e"));
        assert!(words.contains('E') || words.contains('e'), "{words}");
        assert!(words.contains("Add"), "{words}");
    }

    fn start_of(state: &mut State, now: Instant) -> Start {
        state.begin(now)
    }

    #[test]
    fn a_declined_shortcut_is_not_asked_for_again() {
        let now = Instant::now();
        let mut state = State::default();
        assert_eq!(
            start_of(&mut state, now),
            Start::Spawn,
            "the first launch asks once"
        );
        assert_eq!(
            start_of(&mut state, now),
            Start::Waiting(None),
            "a running attempt is not started twice"
        );
        state.failed(&ShortcutError::PermissionDenied, now);
        assert_eq!(
            start_of(&mut state, now + Duration::from_secs(600)),
            Start::Refused("shortcut permission was declined".to_string()),
            "declining the portal prompt is not prompted again"
        );
        state.reopen();
        assert_eq!(
            start_of(&mut state, now),
            Start::Spawn,
            "recording a new chord asks again"
        );
    }

    #[test]
    fn a_shortcut_the_desktop_could_not_bind_yet_is_tried_again() {
        let now = Instant::now();
        let mut state = State::default();
        assert_eq!(start_of(&mut state, now), Start::Spawn);
        state.failed(&ShortcutError::Unsupported, now);
        let refused = "global shortcuts are unsupported in this desktop session".to_string();
        assert_eq!(
            start_of(&mut state, now),
            Start::Waiting(Some(refused.clone())),
            "a desktop without the portal is asked again later, not given up on"
        );
        assert_eq!(
            start_of(&mut state, now + RETRY_FIRST - Duration::from_millis(1)),
            Start::Waiting(Some(refused.clone())),
            "and not before the first retry is due"
        );
        assert_eq!(
            start_of(&mut state, now + RETRY_FIRST),
            Start::Spawn,
            "the probe runs once the first retry is due"
        );
        state.failed(&ShortcutError::Backend("portal disconnected".into()), now);
        assert!(
            state.resolved(),
            "a wait for a retry is settled, so a view watching it stops polling"
        );
        assert_eq!(
            start_of(&mut state, now + RETRY_FIRST),
            Start::Waiting(Some("shortcut backend: portal disconnected".to_string())),
            "a failed retry waits for the next one"
        );
        assert_eq!(
            state.problem(),
            None,
            "nothing is refused while Mend keeps trying"
        );
    }

    #[test]
    fn a_shortcut_that_conflicts_is_not_asked_for_again() {
        let mut state = State::default();
        let now = Instant::now();
        state.begin(now);
        state.failed(&ShortcutError::Conflict, now);
        assert_eq!(
            start_of(&mut state, now + Duration::from_secs(600)),
            Start::Refused("shortcut is already registered".to_string())
        );
        assert_eq!(
            state.problem().as_deref(),
            Some("shortcut is already registered")
        );
    }

    #[test]
    fn the_first_retry_waits_fifteen_seconds_and_each_later_one_longer() {
        assert_eq!(retry_delay(1), RETRY_FIRST);
        assert_eq!(retry_delay(2), Duration::from_secs(30));
        assert_eq!(retry_delay(3), Duration::from_secs(60));
        assert_eq!(retry_delay(4), RETRY_LONGEST);
        assert_eq!(retry_delay(40), RETRY_LONGEST);
    }

    #[test]
    fn a_decided_answer_is_not_retried_and_a_later_one_may_be() {
        assert!(!retryable(&ShortcutError::PermissionDenied));
        assert!(!retryable(&ShortcutError::Conflict));
        assert!(!retryable(&ShortcutError::InvalidAccelerator(
            "ctrl+c lacks a key".to_string()
        )));
        assert!(retryable(&ShortcutError::Unsupported));
        assert!(retryable(&ShortcutError::Backend("niri".to_string())));
        assert!(
            retryable(&ShortcutError::NotRunning),
            "an app that is still starting answers later"
        );
    }

    #[test]
    fn a_new_chord_retries_at_once_after_a_lost_portal() {
        let now = Instant::now();
        let mut state = State::default();
        state.begin(now);
        state.failed(&ShortcutError::Unsupported, now);
        assert_eq!(
            start_of(&mut state, now),
            Start::Waiting(Some(
                "global shortcuts are unsupported in this desktop session".to_string()
            ))
        );
        state.reopen();
        assert_eq!(
            start_of(&mut state, now),
            Start::Spawn,
            "the wait a failed chord left behind does not hold the next one back"
        );
    }

    #[test]
    fn the_default_chord_is_the_one_the_settings_file_names() {
        assert_eq!(DEFAULT, mend_core::settings::DEFAULT_SHORTCUT);
    }

    #[test]
    fn a_refusal_stays_readable_until_a_chord_is_registered() {
        let mut state = State::default();
        assert!(!state.resolved(), "nothing tried yet is still pending");
        assert_eq!(state.problem(), None);
        state.running = true;
        assert!(!state.resolved(), "an attempt in flight is pending");
        state.running = false;
        state.refused = Some("shortcut is already registered".to_string());
        assert!(state.resolved());
        assert_eq!(
            state.problem().as_deref(),
            Some("shortcut is already registered"),
            "the reason stays until something works"
        );
        state.refused = None;
        state.begin(Instant::now());
        assert!(!state.resolved(), "a retry is pending again");
        assert_eq!(
            state.problem(),
            None,
            "and no longer reports the old reason"
        );
    }
}
