use std::sync::Mutex;
use std::sync::mpsc::Sender;

use rune::{AppHandle, Shortcut, ShortcutId, Tx};

use crate::controller::Event;
use crate::shell::Shell;

#[cfg(target_os = "macos")]
pub const DEFAULT: &str = "ctrl+option+m";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT: &str = "ctrl+alt+m";

pub const BIND: &str = "bind = CTRL ALT, M, global, app.mend:check-selection";

const NAME: &str = "check-selection";
const DESCRIPTION: &str = "Check the selected text with Mend";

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

pub trait Keys: Send + Sync {
    fn shortcut(&self) -> Shortcut;
    fn install(&self) -> Result<(), String>;
    fn change(&self, next: &Shortcut) -> Result<(), String>;
}

pub struct Live {
    handle: AppHandle<Shell>,
    press: Sender<Event>,
    current: Mutex<Shortcut>,
    registered: Mutex<Option<ShortcutId>>,
}

impl Live {
    pub fn new(handle: AppHandle<Shell>, press: Sender<Event>, shortcut: Shortcut) -> Self {
        Live {
            handle,
            press,
            current: Mutex::new(shortcut),
            registered: Mutex::new(None),
        }
    }

    fn register(&self, shortcut: &Shortcut) -> Result<ShortcutId, String> {
        let press = self.press.clone();
        let handle = self.handle.clone();
        self.handle
            .register_shortcut_named(
                shortcut.clone(),
                NAME,
                DESCRIPTION,
                move |_: &mut Shell, _: &mut Tx| {
                    let _ = press.send(Event::Trigger);
                    handle.wake();
                },
            )
            .map_err(|error| error.to_string())
    }
}

impl Keys for Live {
    fn shortcut(&self) -> Shortcut {
        self.current
            .lock()
            .map(|current| current.clone())
            .unwrap_or_else(|_| parse(DEFAULT))
    }

    fn install(&self) -> Result<(), String> {
        let mut registered = self
            .registered
            .lock()
            .map_err(|_| "the shortcut state is poisoned".to_string())?;
        if registered.is_some() {
            return Ok(());
        }
        let id = self.register(&self.shortcut())?;
        *registered = Some(id);
        Ok(())
    }

    fn change(&self, next: &Shortcut) -> Result<(), String> {
        let id = self.register(next)?;
        let previous = {
            let mut registered = self
                .registered
                .lock()
                .map_err(|_| "the shortcut state is poisoned".to_string())?;
            registered.replace(id)
        };
        if let Some(previous) = previous {
            let _ = self.handle.unregister_shortcut(previous);
        }
        if let Ok(mut current) = self.current.lock() {
            *current = next.clone();
        }
        Ok(())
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
}
