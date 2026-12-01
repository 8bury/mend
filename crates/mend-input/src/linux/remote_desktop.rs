mod keymap;

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use zbus::zvariant::{OwnedObjectPath, Value};

use crate::Error;
use crate::linux::paste::Chord;
use crate::linux::portal::{Event, PortalBus};

pub(crate) const INTERFACE: &str = "org.freedesktop.portal.RemoteDesktop";

const XK_CONTROL_L: i32 = 0xffe3;
const XK_A: i32 = 0x61;
const XK_C: i32 = 0x63;
const XK_V: i32 = 0x76;
const XK_SHIFT_L: i32 = 0xffe1;

const EVDEV_KEY_LEFTCTRL: i32 = 29;
const EVDEV_KEY_A: i32 = 30;
const EVDEV_KEY_C: i32 = 46;
const EVDEV_KEY_V: i32 = 47;
const EVDEV_KEY_LEFTSHIFT: i32 = 42;

const PRESSED: u32 = 1;
const RELEASED: u32 = 0;

const DIALOG_THRESHOLD: Duration = Duration::from_millis(500);

pub(crate) struct RemoteDesktop {
    bus: PortalBus,
    session: OwnedObjectPath,
    restorable: bool,
    prompted: bool,
    ended: bool,
}

impl RemoteDesktop {
    pub(crate) fn start() -> Result<Self, Error> {
        let mut bus = PortalBus::open(INTERFACE)?.ok_or_else(|| {
            Error::Unsupported(format!(
                "the desktop has no RemoteDesktop portal ({INTERFACE})"
            ))
        })?;
        let began = Instant::now();
        let session = bus.create_session()?;
        let restore = (bus.version >= 2).then(load_restore_token).flatten();
        bus.select_devices(&session, restore.as_deref())?;
        let started = bus.start(&session)?;
        let devices = started
            .get("devices")
            .and_then(|devices| u32::try_from(devices).ok())
            .unwrap_or(0);
        if devices & 1 == 0 {
            bus.close_session(session.as_str());
            return Err(Error::Failed(
                "the desktop did not allow Mend to use the keyboard".into(),
            ));
        }
        let prompted = restore.is_none() || began.elapsed() >= DIALOG_THRESHOLD;
        let mut restorable = false;
        if let Some(token) = started
            .get("restore_token")
            .and_then(|token| <&str>::try_from(token).ok())
            && save_restore_token(token).is_ok()
        {
            restorable = true;
        }
        Ok(Self {
            bus,
            session,
            restorable,
            prompted,
            ended: false,
        })
    }

    pub(crate) fn restorable(&self) -> bool {
        self.restorable
    }

    pub(crate) fn prompted(&self) -> bool {
        self.prompted
    }

    pub(crate) fn closed(&mut self) -> bool {
        if !self.ended {
            let session = self.session.as_str().to_owned();
            self.ended = self
                .bus
                .events()
                .into_iter()
                .any(|(closed, event)| closed == session && event == Event::Closed);
        }
        self.ended
    }

    pub(crate) fn send(&self, chord: Chord, shift: bool) -> Result<(), Error> {
        let keymap = keymap::read();
        let (encoding, keys) = chord_keys(chord, shift, keymap.as_ref());
        send_keys(&keys, |key, state| {
            self.bus.call_portal(
                encoding.method(),
                &(&self.session, HashMap::<&str, Value<'_>>::new(), key, state),
            )
        })
    }
}

impl Drop for RemoteDesktop {
    fn drop(&mut self) {
        if !self.closed() {
            self.bus.close_session(self.session.as_str());
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Encoding {
    Keycode,
    Keysym,
}

impl Encoding {
    fn method(self) -> &'static str {
        match self {
            Self::Keycode => "NotifyKeyboardKeycode",
            Self::Keysym => "NotifyKeyboardKeysym",
        }
    }
}

fn send_keys(
    keys: &[(i32, u32)],
    mut notify: impl FnMut(i32, u32) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut pressed = Vec::new();
    for &(key, state) in keys {
        if state == PRESSED {
            pressed.push(key);
        }
        if let Err(error) = notify(key, state) {
            for key in pressed.iter().rev() {
                let _ = notify(*key, RELEASED);
            }
            return Err(error);
        }
        if state == RELEASED
            && let Some(index) = pressed.iter().rposition(|held| *held == key)
        {
            pressed.remove(index);
        }
    }
    Ok(())
}

fn chord_keys(
    chord: Chord,
    shift: bool,
    keymap: Option<&keymap::Groups>,
) -> (Encoding, Vec<(i32, u32)>) {
    let (letter, physical) = match chord {
        Chord::SelectAll => (XK_A, EVDEV_KEY_A),
        Chord::Copy => (XK_C, EVDEV_KEY_C),
        Chord::Paste => (XK_V, EVDEV_KEY_V),
    };
    let keycode = keymap.and_then(|groups| {
        if !types(groups, EVDEV_KEY_LEFTCTRL, XK_CONTROL_L) {
            return None;
        }
        let letter = u32::try_from(letter).ok()?;
        keymap::resolve(groups, letter).or_else(|| {
            let physical = u16::try_from(physical).ok()?;
            (!keymap::anywhere(groups, letter)).then_some(physical)
        })
    });
    match keycode {
        Some(code) => (
            Encoding::Keycode,
            presses(
                EVDEV_KEY_LEFTCTRL,
                shift.then_some(EVDEV_KEY_LEFTSHIFT),
                i32::from(code),
            ),
        ),
        None => (
            Encoding::Keysym,
            presses(XK_CONTROL_L, shift.then_some(XK_SHIFT_L), letter),
        ),
    }
}

fn types(groups: &keymap::Groups, code: i32, keysym: i32) -> bool {
    let (Ok(code), Ok(keysym)) = (u16::try_from(code), u32::try_from(keysym)) else {
        return false;
    };
    keymap::every_group(groups, code, keysym)
}

fn presses(control: i32, shift: Option<i32>, key: i32) -> Vec<(i32, u32)> {
    let mut keys = vec![(control, PRESSED)];
    keys.extend(shift.map(|shift| (shift, PRESSED)));
    keys.extend([(key, PRESSED), (key, RELEASED)]);
    keys.extend(shift.map(|shift| (shift, RELEASED)));
    keys.push((control, RELEASED));
    keys
}

fn restore_token_path() -> Result<PathBuf, Error> {
    let config = dirs::config_dir()
        .ok_or_else(|| Error::Failed("the user's config directory is unknown".into()))?;
    Ok(config.join("mend").join("remote-desktop-token"))
}

fn load_restore_token() -> Option<String> {
    let token = std::fs::read_to_string(restore_token_path().ok()?).ok()?;
    let token = token.trim();
    (!token.is_empty() && token.len() <= 1024).then(|| token.to_owned())
}

fn save_restore_token(token: &str) -> Result<(), Error> {
    let path = restore_token_path()?;
    let directory = path
        .parent()
        .ok_or_else(|| Error::Failed("the grant has no folder".into()))?;
    std::fs::create_dir_all(directory)
        .map_err(|error| Error::Failed(format!("could not save the grant: {error}")))?;
    let _ = std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700));
    let staged = directory.join(format!(".remote-desktop-token.{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&staged)
        .map_err(|error| Error::Failed(format!("could not stage the grant: {error}")))?;
    file.write_all(token.as_bytes())
        .map_err(|error| Error::Failed(format!("could not save the grant: {error}")))?;
    file.sync_all()
        .map_err(|error| Error::Failed(format!("could not save the grant: {error}")))?;
    std::fs::rename(&staged, &path)
        .map_err(|error| Error::Failed(format!("could not save the grant: {error}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT_KEYSYM: u32 = 0xffe1;

    fn qwerty() -> keymap::Groups {
        vec![vec![
            (29, u32::try_from(XK_CONTROL_L).unwrap()),
            (42, SHIFT_KEYSYM),
            (30, u32::try_from(XK_A).unwrap()),
            (46, u32::try_from(XK_C).unwrap()),
            (47, u32::try_from(XK_V).unwrap()),
        ]]
    }

    fn swapcaps() -> keymap::Groups {
        vec![vec![
            (29, 0xffe5),
            (58, u32::try_from(XK_CONTROL_L).unwrap()),
            (42, SHIFT_KEYSYM),
            (47, u32::try_from(XK_V).unwrap()),
        ]]
    }

    fn russian() -> keymap::Groups {
        vec![vec![
            (29, u32::try_from(XK_CONTROL_L).unwrap()),
            (42, SHIFT_KEYSYM),
            (30, 0x6c6),
            (46, 0x6d3),
            (47, 0x6cd),
        ]]
    }

    fn ways() -> [Option<keymap::Groups>; 2] {
        [None, Some(qwerty())]
    }

    #[test]
    fn paste_keys_balance_their_modifiers() {
        assert_eq!(
            chord_keys(Chord::Paste, false, None),
            (
                Encoding::Keysym,
                vec![
                    (XK_CONTROL_L, PRESSED),
                    (XK_V, PRESSED),
                    (XK_V, RELEASED),
                    (XK_CONTROL_L, RELEASED)
                ]
            )
        );
        let keymap = qwerty();
        assert_eq!(
            chord_keys(Chord::Paste, false, Some(&keymap)),
            (
                Encoding::Keycode,
                vec![
                    (EVDEV_KEY_LEFTCTRL, PRESSED),
                    (47, PRESSED),
                    (47, RELEASED),
                    (EVDEV_KEY_LEFTCTRL, RELEASED)
                ]
            )
        );
    }

    #[test]
    fn a_letter_no_group_has_goes_out_on_its_physical_key() {
        let keymap = russian();
        assert_eq!(
            chord_keys(Chord::Paste, false, Some(&keymap)),
            (
                Encoding::Keycode,
                vec![
                    (EVDEV_KEY_LEFTCTRL, PRESSED),
                    (EVDEV_KEY_V, PRESSED),
                    (EVDEV_KEY_V, RELEASED),
                    (EVDEV_KEY_LEFTCTRL, RELEASED)
                ]
            )
        );
        for (chord, code) in [(Chord::SelectAll, EVDEV_KEY_A), (Chord::Copy, EVDEV_KEY_C)] {
            assert_eq!(
                chord_keys(chord, false, Some(&keymap)),
                (
                    Encoding::Keycode,
                    vec![
                        (EVDEV_KEY_LEFTCTRL, PRESSED),
                        (code, PRESSED),
                        (code, RELEASED),
                        (EVDEV_KEY_LEFTCTRL, RELEASED)
                    ]
                )
            );
        }
    }

    #[test]
    fn disagreeing_groups_still_send_keysyms() {
        let keymap = vec![
            vec![(29, 0xffe3), (47, 0x76)],
            vec![(29, 0xffe3), (52, 0x76)],
        ];
        assert_eq!(
            chord_keys(Chord::Paste, false, Some(&keymap)),
            (
                Encoding::Keysym,
                vec![
                    (XK_CONTROL_L, PRESSED),
                    (XK_V, PRESSED),
                    (XK_V, RELEASED),
                    (XK_CONTROL_L, RELEASED)
                ]
            )
        );
    }

    #[test]
    fn select_all_and_copy_never_take_a_shift() {
        let keymap = qwerty();
        for (chord, keysym, code) in [(Chord::SelectAll, XK_A, 30), (Chord::Copy, XK_C, 46)] {
            assert_eq!(
                chord_keys(chord, false, None),
                (
                    Encoding::Keysym,
                    vec![
                        (XK_CONTROL_L, PRESSED),
                        (keysym, PRESSED),
                        (keysym, RELEASED),
                        (XK_CONTROL_L, RELEASED)
                    ]
                )
            );
            assert_eq!(
                chord_keys(chord, false, Some(&keymap)),
                (
                    Encoding::Keycode,
                    vec![
                        (EVDEV_KEY_LEFTCTRL, PRESSED),
                        (code, PRESSED),
                        (code, RELEASED),
                        (EVDEV_KEY_LEFTCTRL, RELEASED)
                    ]
                )
            );
        }
    }

    #[test]
    fn a_terminal_chord_holds_shift_until_the_letter_comes_back() {
        let keymap = qwerty();
        assert_eq!(
            chord_keys(Chord::Paste, true, Some(&keymap)),
            (
                Encoding::Keycode,
                vec![
                    (EVDEV_KEY_LEFTCTRL, PRESSED),
                    (EVDEV_KEY_LEFTSHIFT, PRESSED),
                    (EVDEV_KEY_V, PRESSED),
                    (EVDEV_KEY_V, RELEASED),
                    (EVDEV_KEY_LEFTSHIFT, RELEASED),
                    (EVDEV_KEY_LEFTCTRL, RELEASED)
                ]
            )
        );
    }

    #[test]
    fn a_shifted_chord_without_a_keymap_falls_back_to_keysyms() {
        assert_eq!(
            chord_keys(Chord::Copy, true, None),
            (
                Encoding::Keysym,
                vec![
                    (XK_CONTROL_L, PRESSED),
                    (XK_SHIFT_L, PRESSED),
                    (XK_C, PRESSED),
                    (XK_C, RELEASED),
                    (XK_SHIFT_L, RELEASED),
                    (XK_CONTROL_L, RELEASED)
                ]
            )
        );
    }

    #[test]
    fn moved_modifiers_fall_back_to_keysyms() {
        let keymap = swapcaps();
        assert_eq!(
            chord_keys(Chord::Paste, false, Some(&keymap)),
            (
                Encoding::Keysym,
                vec![
                    (XK_CONTROL_L, PRESSED),
                    (XK_V, PRESSED),
                    (XK_V, RELEASED),
                    (XK_CONTROL_L, RELEASED)
                ]
            )
        );
    }

    #[test]
    fn a_successful_paste_sends_each_key_once() {
        for keymap in ways() {
            for chord in [Chord::Paste, Chord::SelectAll, Chord::Copy] {
                let (_, keys) = chord_keys(chord, false, keymap.as_ref());
                let mut sent = Vec::new();
                send_keys(&keys, |key, state| {
                    sent.push((key, state));
                    Ok(())
                })
                .unwrap();
                assert_eq!(sent, keys);
            }
        }
    }

    #[test]
    fn a_failed_paste_releases_the_keys_it_still_holds() {
        for keymap in ways() {
            for chord in [Chord::Paste, Chord::SelectAll, Chord::Copy] {
                let (_, keys) = chord_keys(chord, false, keymap.as_ref());
                for fail_at in 0..keys.len() {
                    let mut sent = Vec::new();
                    let result = send_keys(&keys, |key, state| {
                        sent.push((key, state));
                        if sent.len() == fail_at + 1 {
                            return Err(Error::Failed("injected failure".into()));
                        }
                        Ok(())
                    });
                    assert!(result.is_err());
                    let mut held: Vec<_> = keys[..=fail_at]
                        .iter()
                        .filter(|(_, state)| *state == PRESSED)
                        .map(|(key, _)| *key)
                        .collect();
                    for (key, state) in &keys[..fail_at] {
                        if *state == RELEASED
                            && let Some(index) = held.iter().rposition(|held| held == key)
                        {
                            held.remove(index);
                        }
                    }
                    let mut expected: Vec<_> =
                        held.into_iter().map(|key| (key, RELEASED)).collect();
                    expected.reverse();
                    assert_eq!(&sent[fail_at + 1..], expected, "failed at {fail_at}");
                }
            }
        }
    }
}
