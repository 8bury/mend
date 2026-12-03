use std::mem::size_of;
use std::ptr;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
    KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyExW, SendInput, VK_CONTROL, VK_LWIN, VK_MENU,
    VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::Error;
use crate::job::{MODIFIER_WAIT_LIMIT, wait_for_modifiers};

pub(crate) const SELECT_ALL: u16 = 0x41;
pub(crate) const COPY: u16 = 0x43;
pub(crate) const PASTE: u16 = 0x56;

const CONFLICTING_MODIFIERS: [u16; 4] = [VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN];

pub(crate) fn chord(key: u16, shift: bool) -> Result<(), Error> {
    let held = key_held(VK_CONTROL);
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
    CONFLICTING_MODIFIERS.into_iter().any(key_held)
}

fn key_held(key: u16) -> bool {
    unsafe { GetAsyncKeyState(i32::from(key)) < 0 }
}

fn key_inputs(key: u16, shift: bool, control_held: bool) -> Vec<INPUT> {
    chord_specs(key, shift, control_held)
        .into_iter()
        .map(|(key, flags)| keyboard_input(key, foreground_scan_code(key), flags))
        .collect()
}

fn release_inputs(key: u16, shift: bool, control_held: bool) -> Vec<INPUT> {
    released(key, shift, control_held)
        .into_iter()
        .map(|key| keyboard_input(key, foreground_scan_code(key), KEYEVENTF_KEYUP))
        .collect()
}

fn released(key: u16, shift: bool, control_held: bool) -> Vec<u16> {
    let mut pressed = chord_specs(key, shift, control_held)
        .into_iter()
        .filter(|(_, flags)| *flags == 0)
        .map(|(key, _)| key)
        .collect::<Vec<u16>>();
    pressed.reverse();
    pressed
}

fn chord_specs(key: u16, shift: bool, control_held: bool) -> Vec<(u16, u32)> {
    let mut specs = Vec::with_capacity(6);
    if !control_held {
        specs.push((VK_CONTROL, 0));
    }
    if shift {
        specs.push((VK_SHIFT, 0));
    }
    specs.push((key, 0));
    specs.push((key, KEYEVENTF_KEYUP));
    if shift {
        specs.push((VK_SHIFT, KEYEVENTF_KEYUP));
    }
    if !control_held {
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

    #[test]
    fn a_plain_chord_presses_control_once_around_its_key() {
        assert_eq!(
            chord_specs(PASTE, false, false),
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
            chord_specs(COPY, true, false),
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
        assert_eq!(
            chord_specs(PASTE, false, true),
            [(PASTE, 0), (PASTE, KEYEVENTF_KEYUP)]
        );
        assert_eq!(
            chord_specs(PASTE, true, true),
            [
                (VK_SHIFT, 0),
                (PASTE, 0),
                (PASTE, KEYEVENTF_KEYUP),
                (VK_SHIFT, KEYEVENTF_KEYUP)
            ]
        );
    }

    #[test]
    fn every_key_pressed_by_a_chord_is_released_afterwards() {
        for (key, shift, control_held) in [
            (PASTE, false, false),
            (PASTE, true, false),
            (COPY, true, false),
            (SELECT_ALL, false, false),
            (PASTE, false, true),
            (PASTE, true, true),
        ] {
            let mut pressed: Vec<u16> = Vec::new();
            for (key, flags) in chord_specs(key, shift, control_held) {
                if flags == 0 {
                    pressed.push(key);
                } else if let Some(index) = pressed.iter().rposition(|held| *held == key) {
                    pressed.remove(index);
                }
            }
            assert!(
                pressed.is_empty(),
                "{key} {shift} {control_held} left {pressed:?} down"
            );
        }
    }

    #[test]
    fn select_all_and_copy_are_distinct_virtual_keys() {
        assert_ne!(SELECT_ALL, COPY);
        assert_ne!(COPY, PASTE);
        assert!(!CONFLICTING_MODIFIERS.contains(&VK_CONTROL));
    }

    #[test]
    fn a_cleanup_releases_the_key_before_the_modifiers() {
        assert_eq!(released(PASTE, true, false), [PASTE, VK_SHIFT, VK_CONTROL]);
        assert_eq!(released(PASTE, false, true), [PASTE]);
    }
}
