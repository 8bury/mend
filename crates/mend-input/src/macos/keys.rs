use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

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

const REMOTE_GAP: Duration = Duration::from_millis(15);
const LOCAL_GAP: Duration = Duration::from_millis(3);

const REMOTE_CONTROL_CLIENTS: &[&str] = &[
    "com.microsoft.rdc.macos",
    "com.microsoft.windowsapp",
    "com.apple.ScreenSharing",
    "com.philandro.anydesk",
    "com.amazon.workspaces",
];

const REMOTE_CONTROL_FAMILIES: &[&str] = &[
    "com.vmware.",
    "com.omnissa.",
    "com.parallels.",
    "com.utmapp.",
    "org.virtualbox.",
    "com.citrix.",
    "com.p5sys.jump.",
    "com.edovia.screens",
    "com.realvnc.",
    "com.teamviewer.",
    "tv.parsec.",
    "com.lemonmojo.royaltsx",
    "com.devolutions.",
    "com.splashtop.",
    "com.moonlight-stream.",
];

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

pub(crate) fn post_command(key: u16, gap: Duration) -> Result<(), Error> {
    let events = command_specs(key)
        .into_iter()
        .map(KeyboardEvent::new)
        .collect::<Result<Vec<_>, Error>>()?;
    for (index, event) in events.iter().enumerate() {
        if index > 0 {
            thread::sleep(gap);
        }
        event.post();
    }
    Ok(())
}

pub(crate) fn shortcut_gap(app: Option<&str>) -> Duration {
    match app {
        Some(app) if !is_remote_control_client(app) => LOCAL_GAP,
        _ => REMOTE_GAP,
    }
}

fn is_remote_control_client(app: &str) -> bool {
    REMOTE_CONTROL_CLIENTS
        .iter()
        .any(|client| client.eq_ignore_ascii_case(app))
        || REMOTE_CONTROL_FAMILIES.iter().any(|family| {
            app.get(..family.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(family))
        })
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

    #[test]
    fn remote_desktop_and_vm_clients_get_the_slow_pace() {
        for client in [
            "com.microsoft.rdc.macos",
            "COM.MICROSOFT.WINDOWSAPP",
            "com.apple.ScreenSharing",
            "com.vmware.fusion",
            "com.vmware.horizon",
            "com.parallels.desktop.console",
            "com.utmapp.UTM",
            "org.virtualbox.app.VirtualBoxVM",
            "com.citrix.receiver.icaviewer.mac",
            "com.p5sys.jump.mac.viewer",
            "com.edovia.screens5.mac",
            "com.teamviewer.TeamViewer",
            "com.philandro.anydesk",
            "tv.parsec.www",
        ] {
            assert!(is_remote_control_client(client), "{client}");
            assert_eq!(shortcut_gap(Some(client)), REMOTE_GAP, "{client}");
        }
    }

    #[test]
    fn local_apps_get_the_fast_pace() {
        for app in [
            "com.apple.Safari",
            "com.apple.Terminal",
            "com.microsoft.VSCode",
            "com.microsoft.Word",
            "com.microsoft.rdc.macos.beta",
            "com.tinyspeck.slackmacgap",
            "com.google.Chrome",
            "dev.zed.Zed",
            "com.mitchellh.ghostty",
        ] {
            assert!(!is_remote_control_client(app), "{app}");
            assert_eq!(shortcut_gap(Some(app)), LOCAL_GAP, "{app}");
        }
    }

    #[test]
    fn an_unnamed_app_gets_the_slow_pace() {
        assert_eq!(shortcut_gap(None), REMOTE_GAP);
        assert_eq!(shortcut_gap(Some("")), LOCAL_GAP, "an empty name is not remote");
    }

    #[test]
    fn the_local_pace_cuts_the_paste_shortcut_below_ten_milliseconds() {
        assert!(LOCAL_GAP * 3 < Duration::from_millis(10));
        assert_eq!(REMOTE_GAP * 3, Duration::from_millis(45));
    }
}
