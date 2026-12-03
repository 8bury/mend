use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use rune::{AppHandle, Shortcut, ShortcutId, Tx};

use crate::controller::Event;
use crate::shell::Shell;

pub const DEFAULT: &str = mend_core::settings::DEFAULT_SHORTCUT;

pub const BIND: &str = "bind = CTRL ALT, M, global, app.mend:check-selection";

const NAME: &str = "check-selection";
const DESCRIPTION: &str = "Check the selected text with Mend";
const POISONED: &str = "the shortcut state is poisoned";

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

#[derive(Debug, Default)]
struct State {
    registered: Option<ShortcutId>,
    running: bool,
    refused: Option<String>,
}

impl State {
    fn try_start(&mut self) -> bool {
        if self.registered.is_some() || self.running || self.refused.is_some() {
            return false;
        }
        self.running = true;
        true
    }

    fn problem(&self) -> Option<String> {
        if self.registered.is_some() {
            return None;
        }
        self.refused.clone()
    }

    fn resolved(&self) -> bool {
        !self.running && (self.registered.is_some() || self.refused.is_some())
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

    fn register(&self, shortcut: &Shortcut) -> Result<ShortcutId, String> {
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
                state.registered = Some(id);
                state.refused = None;
                Ok(())
            }
            Err(message) => {
                state.registered = self.register(&before).ok();
                if state.registered.is_none() {
                    state.refused = Some(message.clone());
                }
                Err(message)
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn replace(&self, state: &mut State, next: &Shortcut) -> Result<(), String> {
        let id = self.register(next)?;
        state.refused = None;
        if let Some(previous) = state.registered.replace(id) {
            self.unregister(previous);
        }
        Ok(())
    }
}

fn register(
    handle: &AppHandle<Shell>,
    press: &Sender<Event>,
    shortcut: &Shortcut,
) -> Result<ShortcutId, String> {
    let press = press.clone();
    let wake = handle.clone();
    handle
        .register_shortcut_named(
            shortcut.clone(),
            NAME,
            DESCRIPTION,
            move |_: &mut Shell, _: &mut Tx| {
                let _ = press.send(Event::Trigger);
                wake.wake();
            },
        )
        .map_err(|error| error.to_string())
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
        if let Some(refused) = &state.refused {
            return Err(refused.clone());
        }
        if !state.try_start() {
            return Ok(());
        }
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
                    state.running = false;
                    match result {
                        Ok(id) if state.registered.is_none() => state.registered = Some(id),
                        Ok(id) => {
                            let _ = handle.unregister_shortcut(id);
                        }
                        Err(message) => {
                            if state.registered.is_none() && state.refused.is_none() {
                                state.refused = Some(message);
                            }
                        }
                    }
                }
                worker.wake();
            });
        match spawned {
            Ok(_) => Ok(()),
            Err(error) => {
                state.running = false;
                Err(format!("the shortcut could not be started: {error}"))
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
    fn a_declined_shortcut_is_not_asked_for_again() {
        let mut state = State::default();
        assert!(state.try_start(), "the first launch asks once");
        assert!(!state.try_start(), "a running attempt is not started twice");
        state.running = false;
        state.refused = Some("the desktop did not allow it".to_string());
        assert!(
            !state.try_start(),
            "declining the portal prompt is not prompted again"
        );
        state.refused = None;
        assert!(state.try_start(), "recording a new chord asks again");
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
        state.try_start();
        assert!(!state.resolved(), "a retry is pending again");
        assert_eq!(
            state.problem(),
            None,
            "and no longer reports the old reason"
        );
    }
}
