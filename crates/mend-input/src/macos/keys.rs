use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Error;
use crate::job::{MODIFIER_WAIT_LIMIT, wait_for_modifiers};

const HID_EVENT_TAP: u32 = 0;
const FLAGS_CHANGED_EVENT: u32 = 12;
const COMBINED_SESSION_STATE: u32 = 0;

const COMMAND_FLAG: u64 = 1 << 20;

pub(crate) const SELECT_ALL: u16 = 0;
pub(crate) const COPY: u16 = 8;
pub(crate) const PASTE: u16 = 9;

const COMMAND_KEY_CODE: u16 = 55;
const MODIFIER_KEY_CODES: [u16; 8] = [54, 55, 56, 58, 59, 60, 61, 62];

static PROMPTED: AtomicBool = AtomicBool::new(false);

type EventRef = *mut c_void;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreateKeyboardEvent(source: *mut c_void, key: u16, down: bool) -> EventRef;
    fn CGEventSetFlags(event: EventRef, flags: u64);
    fn CGEventSetType(event: EventRef, event_type: u32);
    fn CGEventPost(tap: u32, event: EventRef);
    fn CGEventSourceKeyState(state_id: u32, key: u16) -> bool;
    safe fn AXIsProcessTrusted() -> bool;
    static kAXTrustedCheckOptionPrompt: *const c_void;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: *const c_void;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *mut c_void;
    fn CFRelease(value: *const c_void);
}

pub(crate) fn trusted() -> bool {
    AXIsProcessTrusted()
}

pub(crate) fn prompt_for_trust() {
    if PROMPTED.swap(true, Ordering::Relaxed) || trusted() {
        return;
    }
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let options = CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            ptr::null(),
            ptr::null(),
        );
        if options.is_null() {
            return;
        }
        AXIsProcessTrustedWithOptions(options);
        CFRelease(options.cast_const());
    }
}

pub(crate) fn post_command(key: u16) -> Result<(), Error> {
    let events = command_specs(key)
        .into_iter()
        .map(KeyboardEvent::new)
        .collect::<Result<Vec<_>, Error>>()?;
    for event in &events {
        event.post();
    }
    Ok(())
}

fn command_specs(key: u16) -> [(u16, bool, u64); 4] {
    [
        (COMMAND_KEY_CODE, true, COMMAND_FLAG),
        (key, true, COMMAND_FLAG),
        (key, false, COMMAND_FLAG),
        (COMMAND_KEY_CODE, false, 0),
    ]
}

pub(crate) fn wait_for_modifier_release() -> Result<(), Error> {
    wait_for_modifiers(MODIFIER_WAIT_LIMIT, || Ok(modifier_held()))
}

fn modifier_held() -> bool {
    MODIFIER_KEY_CODES
        .into_iter()
        .any(|key| unsafe { CGEventSourceKeyState(COMBINED_SESSION_STATE, key) })
}

struct KeyboardEvent(EventRef);

impl KeyboardEvent {
    fn new((key, down, flags): (u16, bool, u64)) -> Result<Self, Error> {
        let event = unsafe { CGEventCreateKeyboardEvent(ptr::null_mut(), key, down) };
        if event.is_null() {
            return Err(Error::Failed("could not create a keyboard event".into()));
        }
        unsafe {
            if MODIFIER_KEY_CODES.contains(&key) {
                CGEventSetType(event, FLAGS_CHANGED_EVENT);
            }
            CGEventSetFlags(event, flags);
        }
        Ok(Self(event))
    }

    fn post(&self) {
        unsafe { CGEventPost(HID_EVENT_TAP, self.0) };
    }
}

impl Drop for KeyboardEvent {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0.cast_const()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_chord_holds_command_across_the_letter() {
        let specs = command_specs(PASTE);

        assert_eq!(
            specs,
            [
                (COMMAND_KEY_CODE, true, COMMAND_FLAG),
                (PASTE, true, COMMAND_FLAG),
                (PASTE, false, COMMAND_FLAG),
                (COMMAND_KEY_CODE, false, 0),
            ]
        );
    }

    #[test]
    fn every_command_chord_starts_and_ends_with_command() {
        for key in [SELECT_ALL, COPY, PASTE] {
            let specs = command_specs(key);
            assert_eq!(specs[0].0, COMMAND_KEY_CODE);
            assert!(specs[0].1);
            assert_eq!(specs[specs.len() - 1].0, COMMAND_KEY_CODE);
            assert!(!specs[specs.len() - 1].1);
            assert_eq!(specs[specs.len() - 1].2, 0, "command comes back up");
            assert_eq!(
                specs.iter().filter(|(_, down, _)| *down).count(),
                2,
                "{key}"
            );
        }
    }

    #[test]
    fn the_letter_presses_carry_the_command_flag() {
        for key in [SELECT_ALL, COPY, PASTE] {
            for (code, _, flags) in command_specs(key) {
                if code != COMMAND_KEY_CODE {
                    assert_eq!(flags, COMMAND_FLAG, "{key}");
                }
            }
        }
    }

    #[test]
    fn the_command_key_is_reported_as_a_modifier() {
        assert!(MODIFIER_KEY_CODES.contains(&COMMAND_KEY_CODE));
        for key in [SELECT_ALL, COPY, PASTE] {
            assert!(!MODIFIER_KEY_CODES.contains(&key), "{key}");
        }
    }

    #[test]
    fn caps_lock_is_not_reported_as_a_held_modifier() {
        const CAPS_LOCK: u16 = 57;

        assert!(!MODIFIER_KEY_CODES.contains(&CAPS_LOCK));
        assert_eq!(
            MODIFIER_KEY_CODES,
            [54, 55, 56, 58, 59, 60, 61, 62],
            "command, shift, option and control on both sides, and nothing that latches"
        );
    }
}
