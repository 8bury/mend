use std::mem::size_of;
use std::ptr;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyExW, SendInput, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RCONTROL, VK_RMENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::Error;
use crate::job::{MODIFIER_WAIT_LIMIT, wait_for_modifiers};

pub(crate) const SELECT_ALL: u16 = 0x41;
pub(crate) const COPY: u16 = 0x43;
pub(crate) const PASTE: u16 = 0x56;

const CONFLICTING_MODIFIERS: [u16; 4] = [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Held {
    control: bool,
    shift: bool,
}

impl Held {
    fn read(key_down: impl Fn(u16) -> bool) -> Self {
        Held {
            control: control_held(&key_down),
            shift: key_down(VK_SHIFT),
        }
    }
}

fn control_held(key_down: impl Fn(u16) -> bool) -> bool {
    key_down(VK_CONTROL) && !altgr_only(&key_down)
}

fn altgr_only(key_down: &impl Fn(u16) -> bool) -> bool {
    key_down(VK_RMENU) && key_down(VK_CONTROL) && !key_down(VK_RCONTROL)
}

pub(crate) fn chord(key: u16, shift: bool) -> Result<(), Error> {
    let held = Held::read(key_down);
    let inputs = key_inputs(key, shift, held);
    let sent = send(&inputs);
    if sent == inputs.len() as u32 {
        return Ok(());
    }
    send(&release_inputs(key, shift, held));
    Err(Error::Failed(format!(
        "Windows blocked Mend's keyboard shortcut: only {sent} of {} key events were sent",
        inputs.len()
    )))
}

pub(crate) fn wait_for_modifier_release() -> Result<(), Error> {
    wait_for_modifiers(MODIFIER_WAIT_LIMIT, || Ok(modifier_held()))
}

fn modifier_held() -> bool {
    CONFLICTING_MODIFIERS.into_iter().any(key_down)
}

fn key_down(key: u16) -> bool {
    unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
}

fn key_inputs(key: u16, shift: bool, held: Held) -> Vec<INPUT> {
    chord_specs(key, shift, held)
        .into_iter()
        .map(|(key, flags)| keyboard_input(key, foreground_scan_code(key), flags))
        .collect()
}

fn release_inputs(key: u16, shift: bool, held: Held) -> Vec<INPUT> {
    chord_specs(key, shift, held)
        .into_iter()
        .rev()
        .filter(|(_, flags)| *flags == 0)
        .map(|(key, _)| keyboard_input(key, foreground_scan_code(key), KEYEVENTF_KEYUP))
        .collect()
}

fn chord_specs(key: u16, shift: bool, held: Held) -> Vec<(u16, u32)> {
    let mut specs = Vec::with_capacity(6);
    if !held.control {
        specs.push((VK_CONTROL, 0));
    }
    if shift && !held.shift {
        specs.push((VK_SHIFT, 0));
    }
    specs.push((key, 0));
    specs.push((key, KEYEVENTF_KEYUP));
    if shift && !held.shift {
        specs.push((VK_SHIFT, KEYEVENTF_KEYUP));
    }
    if !held.control {
        specs.push((VK_CONTROL, KEYEVENTF_KEYUP));
    }
    specs
}

fn keyboard_input(key: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) -> u32 {
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    }
}

fn foreground_scan_code(key: u16) -> u16 {
    unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), ptr::null_mut());
        MapVirtualKeyExW(u32::from(key), MAPVK_VK_TO_VSC, GetKeyboardLayout(thread)) as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING_HELD: Held = Held {
        control: false,
        shift: false,
    };

    const HELD_STATES: [Held; 4] = [
        NOTHING_HELD,
        Held {
            control: true,
            shift: false,
        },
        Held {
            control: false,
            shift: true,
        },
        Held {
            control: true,
            shift: true,
        },
    ];

    #[test]
    fn a_plain_chord_presses_control_once_around_its_key() {
        assert_eq!(
            chord_specs(PASTE, false, NOTHING_HELD),
            [
                (VK_CONTROL, 0),
                (PASTE, 0),
                (PASTE, KEYEVENTF_KEYUP),
                (VK_CONTROL, KEYEVENTF_KEYUP)
            ]
        );
    }

    #[test]
    fn a_terminal_chord_shifts_its_key_and_balances_every_modifier() {
        assert_eq!(
            chord_specs(COPY, true, NOTHING_HELD),
            [
                (VK_CONTROL, 0),
                (VK_SHIFT, 0),
                (COPY, 0),
                (COPY, KEYEVENTF_KEYUP),
                (VK_SHIFT, KEYEVENTF_KEYUP),
                (VK_CONTROL, KEYEVENTF_KEYUP)
            ]
        );
    }

    #[test]
    fn a_control_the_user_holds_is_neither_pressed_nor_released() {
        let held = Held {
            control: true,
            shift: false,
        };
        assert_eq!(
            chord_specs(COPY, false, held),
            [(COPY, 0), (COPY, KEYEVENTF_KEYUP)]
        );
        assert_eq!(
            chord_specs(COPY, true, held),
            [
                (VK_SHIFT, 0),
                (COPY, 0),
                (COPY, KEYEVENTF_KEYUP),
                (VK_SHIFT, KEYEVENTF_KEYUP)
            ]
        );
    }

    #[test]
    fn a_shift_the_user_holds_is_neither_pressed_nor_released() {
        let held = Held {
            control: false,
            shift: true,
        };
        assert_eq!(
            chord_specs(COPY, true, held),
            [
                (VK_CONTROL, 0),
                (COPY, 0),
                (COPY, KEYEVENTF_KEYUP),
                (VK_CONTROL, KEYEVENTF_KEYUP)
            ]
        );
    }

    #[test]
    fn the_keys_read_as_held_are_the_ones_that_are_down() {
        assert_eq!(
            Held::read(|key| matches!(key, VK_CONTROL | VK_SHIFT)),
            Held {
                control: true,
                shift: true
            }
        );
        assert_eq!(
            Held::read(|key| matches!(key, VK_CONTROL | VK_RMENU)),
            NOTHING_HELD
        );
    }

    #[test]
    fn a_chord_that_fails_releases_only_the_keys_it_pressed() {
        for held in HELD_STATES {
            for shift in [false, true] {
                let pressed = chord_specs(COPY, shift, held)
                    .into_iter()
                    .filter(|(_, flags)| *flags == 0)
                    .count();
                assert_eq!(release_inputs(COPY, shift, held).len(), pressed);
            }
        }
    }

    #[test]
    fn altgr_is_not_a_control_the_user_holds() {
        let altgr = |key: u16| matches!(key, VK_CONTROL | VK_RMENU);
        assert!(!control_held(altgr));
        let control = |key: u16| key == VK_CONTROL;
        assert!(control_held(control));
        let both = |key: u16| matches!(key, VK_CONTROL | VK_RMENU | VK_RCONTROL);
        assert!(control_held(both));
        assert!(!control_held(|key| key == VK_RMENU));
        assert!(!control_held(|_| false));
    }

    #[test]
    fn every_key_pressed_by_a_chord_is_released_afterwards() {
        for held in HELD_STATES {
            for (key, shift) in [
                (PASTE, false),
                (PASTE, true),
                (COPY, true),
                (SELECT_ALL, false),
            ] {
                let mut pressed: Vec<u16> = Vec::new();
                for (key, flags) in chord_specs(key, shift, held) {
                    if flags == 0 {
                        pressed.push(key);
                    } else if let Some(index) = pressed.iter().rposition(|down| *down == key) {
                        pressed.remove(index);
                    }
                }
                assert!(pressed.is_empty(), "{key} {shift} left {pressed:?} down");
            }
        }
    }

    #[test]
    fn select_all_and_copy_are_distinct_virtual_keys() {
        assert_ne!(SELECT_ALL, COPY);
        assert_ne!(COPY, PASTE);
        assert!(!CONFLICTING_MODIFIERS.contains(&VK_CONTROL));
    }
}
