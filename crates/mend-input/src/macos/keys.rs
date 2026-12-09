use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use objc2::rc::autoreleasepool;
use objc2_foundation::NSProcessInfo;

use crate::Error;
use crate::job::{MODIFIER_WAIT_LIMIT, wait_for_modifiers};

const HID_EVENT_TAP: u32 = 0;
const FLAGS_CHANGED_EVENT: u32 = 12;
const COMBINED_SESSION_STATE: u32 = 0;

const COMMAND_FLAG: u64 = 1 << 20;

pub(crate) const SELECT_ALL: char = 'a';
pub(crate) const COPY: char = 'c';
pub(crate) const PASTE: char = 'v';

const COMMAND_KEY_CODE: u16 = 55;
const MODIFIER_KEY_CODES: [u16; 8] = [54, 55, 56, 58, 59, 60, 61, 62];

const KEY_ACTION_DISPLAY: u16 = 3;
const NO_DEAD_KEYS: isize = 0;
const NO_MODIFIER_STATE: u32 = 0;
const COMMAND_MODIFIER_STATE: u32 = 1;
const KEY_CODE_LIMIT: u16 = 128;

const ANSI_KEY_CODES: [(char, u16); 3] = [('a', 0), ('c', 8), ('v', 9)];

type CfTypeRef = *const c_void;

const REMOTE_GAP: Duration = Duration::from_millis(15);
const LOCAL_GAP: Duration = Duration::from_millis(3);
const LAYOUT_QUERY_LIMIT: Duration = Duration::from_millis(250);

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
static POST_EVENT_PROMPTED: AtomicBool = AtomicBool::new(false);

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

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    safe fn CGPreflightPostEventAccess() -> bool;
    safe fn CGRequestPostEventAccess() -> bool;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    safe fn IsSecureEventInputEnabled() -> u8;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> CfTypeRef;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> CfTypeRef;
    fn TISGetInputSourceProperty(source: CfTypeRef, key: CfTypeRef) -> CfTypeRef;
    static kTISPropertyUnicodeKeyLayoutData: CfTypeRef;
    fn UCKeyTranslate(
        layout: *const u8,
        key_code: u16,
        key_action: u16,
        modifier_state: u32,
        keyboard_type: u32,
        options: isize,
        dead_key_state: *mut u32,
        max_length: isize,
        actual_length: *mut isize,
        output: *mut u16,
    ) -> i32;
    fn LMGetKbdType() -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: *const c_void;
    fn CFDataGetBytePtr(data: CfTypeRef) -> *const u8;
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

#[link(name = "System")]
unsafe extern "C" {
    static mut _dispatch_main_q: c_void;
    fn dispatch_async_f(
        queue: *mut c_void,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
    fn pthread_main_np() -> i32;
}

pub(crate) fn trusted() -> bool {
    AXIsProcessTrusted()
}

fn claim(prompted: &AtomicBool) -> bool {
    !prompted.swap(true, Ordering::Relaxed)
}

pub(crate) fn prompt_for_trust() {
    if trusted() || !claim(&PROMPTED) {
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

pub(crate) fn posts_events() -> bool {
    CGPreflightPostEventAccess()
}

pub(crate) fn prompt_for_post_event(split: bool) {
    if !split || posts_events() || !claim(&POST_EVENT_PROMPTED) {
        return;
    }
    CGRequestPostEventAccess();
}

pub(crate) fn secure_input() -> bool {
    IsSecureEventInputEnabled() != 0
}

pub(crate) fn operating_system_version() -> (usize, usize) {
    let version = autoreleasepool(|_| NSProcessInfo::processInfo().operatingSystemVersion());
    (
        usize::try_from(version.majorVersion).unwrap_or_default(),
        usize::try_from(version.minorVersion).unwrap_or_default(),
    )
}

pub(crate) fn post_command(character: char, gap: Duration) -> Result<(), Error> {
    let key = shortcut_key_code(character)
        .ok_or_else(|| Error::Failed("the keyboard has no key for this shortcut".into()))?;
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

fn shortcut_key_code(character: char) -> Option<u16> {
    let answer = if unsafe { pthread_main_np() } != 0 {
        Some(lookup_key_code(character))
    } else {
        on_main_queue(character)
    };
    answer_key_code(answer, character)
}

fn answer_key_code(answer: Option<Option<u16>>, character: char) -> Option<u16> {
    answer.flatten().or_else(|| ansi_key_code(character))
}

struct LayoutQuery {
    character: char,
    reply: mpsc::Sender<Option<u16>>,
}

fn on_main_queue(character: char) -> Option<Option<u16>> {
    let (reply, answers) = mpsc::channel();
    let query = Box::into_raw(Box::new(LayoutQuery { character, reply }));
    unsafe { dispatch_async_f(&raw mut _dispatch_main_q, query.cast(), answer_layout_query) };
    answers.recv_timeout(LAYOUT_QUERY_LIMIT).ok()
}

unsafe extern "C" fn answer_layout_query(context: *mut c_void) {
    let query = unsafe { Box::from_raw(context.cast::<LayoutQuery>()) };
    let _ = query.reply.send(lookup_key_code(query.character));
}

fn lookup_key_code(character: char) -> Option<u16> {
    let current = current_layout_source();
    let ascii = ascii_capable_source();
    let layouts = [
        current.as_ref().and_then(layout_bytes),
        ascii.as_ref().and_then(layout_bytes),
    ];
    layout_fallbacks(layouts[0].is_some(), layouts[1].is_some())
        .iter()
        .filter_map(|kind| layouts[kind.slot()])
        .find_map(|layout| key_from_layout(layout, character))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayoutKind {
    Current,
    AsciiCapable,
}

impl LayoutKind {
    const fn slot(self) -> usize {
        match self {
            Self::Current => 0,
            Self::AsciiCapable => 1,
        }
    }
}

const CURRENT_THEN_ASCII: [LayoutKind; 2] = [LayoutKind::Current, LayoutKind::AsciiCapable];
const CURRENT_ONLY: [LayoutKind; 1] = [LayoutKind::Current];
const ASCII_ONLY: [LayoutKind; 1] = [LayoutKind::AsciiCapable];
const NO_LAYOUT: [LayoutKind; 0] = [];

const fn layout_fallbacks(current_layout: bool, ascii_capable: bool) -> &'static [LayoutKind] {
    match (current_layout, ascii_capable) {
        (true, true) => &CURRENT_THEN_ASCII,
        (true, false) => &CURRENT_ONLY,
        (false, true) => &ASCII_ONLY,
        (false, false) => &NO_LAYOUT,
    }
}

fn key_from_layout(layout: *const u8, character: char) -> Option<u16> {
    resolved_key_code(
        |key_code| translated(layout, key_code, COMMAND_MODIFIER_STATE),
        |key_code| translated(layout, key_code, NO_MODIFIER_STATE),
        character,
    )
}

fn resolved_key_code(
    command: impl Fn(u16) -> Option<String>,
    plain: impl Fn(u16) -> Option<String>,
    character: char,
) -> Option<u16> {
    typed_key_code(&command, character).or_else(|| typed_key_code(&plain, character))
}

fn typed_key_code(translate: impl Fn(u16) -> Option<String>, character: char) -> Option<u16> {
    let mut buffer = [0_u8; 4];
    let target = character.encode_utf8(&mut buffer).to_ascii_lowercase();
    (0..KEY_CODE_LIMIT).find(|&key_code| {
        translate(key_code).is_some_and(|translated| translated.eq_ignore_ascii_case(&target))
    })
}

fn ansi_key_code(character: char) -> Option<u16> {
    ANSI_KEY_CODES
        .iter()
        .find(|(letter, _)| letter.eq_ignore_ascii_case(&character))
        .map(|&(_, key_code)| key_code)
}

struct LayoutSource(CfTypeRef);

impl Drop for LayoutSource {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

fn current_layout_source() -> Option<LayoutSource> {
    let source = unsafe { TISCopyCurrentKeyboardLayoutInputSource() };
    (!source.is_null()).then_some(LayoutSource(source))
}

fn ascii_capable_source() -> Option<LayoutSource> {
    let source = unsafe { TISCopyCurrentASCIICapableKeyboardLayoutInputSource() };
    (!source.is_null()).then_some(LayoutSource(source))
}

fn layout_bytes(source: &LayoutSource) -> Option<*const u8> {
    let data = unsafe { TISGetInputSourceProperty(source.0, kTISPropertyUnicodeKeyLayoutData) };
    if data.is_null() {
        return None;
    }
    let bytes = unsafe { CFDataGetBytePtr(data) };
    (!bytes.is_null()).then_some(bytes)
}

fn translated(layout: *const u8, key_code: u16, modifier_state: u32) -> Option<String> {
    let mut dead_key_state = 0;
    let mut output = [0_u16; 4];
    let mut length = 0;
    let status = unsafe {
        UCKeyTranslate(
            layout,
            key_code,
            KEY_ACTION_DISPLAY,
            modifier_state,
            LMGetKbdType().into(),
            NO_DEAD_KEYS,
            &mut dead_key_state,
            output.len() as isize,
            &mut length,
            output.as_mut_ptr(),
        )
    };
    if status != 0 || length <= 0 {
        return None;
    }
    String::from_utf16(&output[..length as usize]).ok()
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

    const SHORTCUTS: [char; 3] = [SELECT_ALL, COPY, PASTE];

    fn ansi_keys() -> Vec<(char, u16)> {
        SHORTCUTS
            .into_iter()
            .map(|character| {
                (
                    character,
                    ansi_key_code(character).expect("every shortcut has an ANSI key"),
                )
            })
            .collect()
    }

    fn layout_of(pairs: &[(u16, &str)]) -> impl Fn(u16) -> Option<String> {
        let pairs = pairs
            .iter()
            .map(|(key_code, letter)| (*key_code, (*letter).to_owned()))
            .collect::<Vec<_>>();
        move |key_code| {
            pairs
                .iter()
                .find(|(code, _)| *code == key_code)
                .map(|(_, letter)| letter.clone())
        }
    }

    #[test]
    fn a_command_chord_holds_command_across_the_letter() {
        let specs = command_specs(ansi_key_code(PASTE).unwrap());

        assert_eq!(
            specs,
            [
                (COMMAND_KEY_CODE, true, COMMAND_FLAG),
                (9, true, COMMAND_FLAG),
                (9, false, COMMAND_FLAG),
                (COMMAND_KEY_CODE, false, 0),
            ]
        );
    }

    #[test]
    fn every_command_chord_starts_and_ends_with_command() {
        for (character, key) in ansi_keys() {
            let specs = command_specs(key);
            assert_eq!(specs[0].0, COMMAND_KEY_CODE);
            assert!(specs[0].1);
            assert_eq!(specs[specs.len() - 1].0, COMMAND_KEY_CODE);
            assert!(!specs[specs.len() - 1].1);
            assert_eq!(specs[specs.len() - 1].2, 0, "command comes back up");
            assert_eq!(
                specs.iter().filter(|(_, down, _)| *down).count(),
                2,
                "{character}"
            );
        }
    }

    #[test]
    fn the_letter_presses_carry_the_command_flag() {
        for (character, key) in ansi_keys() {
            for (code, _, flags) in command_specs(key) {
                if code != COMMAND_KEY_CODE {
                    assert_eq!(flags, COMMAND_FLAG, "{character}");
                }
            }
        }
    }

    #[test]
    fn the_command_key_is_reported_as_a_modifier() {
        assert!(MODIFIER_KEY_CODES.contains(&COMMAND_KEY_CODE));
        for (character, key) in ansi_keys() {
            assert!(!MODIFIER_KEY_CODES.contains(&key), "{character}");
        }
    }

    #[test]
    fn a_shortcut_follows_the_letter_where_the_layout_puts_it() {
        let dvorak = layout_of(&[(47, "v"), (0, "a"), (8, "c")]);

        assert_eq!(typed_key_code(&dvorak, PASTE), Some(47));
        assert_eq!(typed_key_code(&dvorak, SELECT_ALL), Some(0));
        assert_eq!(typed_key_code(&dvorak, COPY), Some(8));
    }

    #[test]
    fn an_input_source_without_layout_data_falls_back_to_the_ascii_capable_layout() {
        assert_eq!(
            layout_fallbacks(false, true),
            &[LayoutKind::AsciiCapable],
            "an IME carries no key layout, so its keyboard layout is the ASCII-capable one"
        );
    }

    #[test]
    fn a_keyboard_layout_is_read_before_the_ascii_capable_one() {
        assert_eq!(
            layout_fallbacks(true, true),
            &[LayoutKind::Current, LayoutKind::AsciiCapable]
        );
        assert_eq!(layout_fallbacks(true, false), &[LayoutKind::Current]);
    }

    #[test]
    fn a_system_without_a_layout_to_read_locates_no_key() {
        assert!(layout_fallbacks(false, false).is_empty());
    }

    #[test]
    fn an_ime_leaves_the_ascii_capable_layout_to_name_the_key() {
        let ime = layout_of(&[]);
        let azerty = layout_of(&[(0, "a"), (8, "c"), (9, "v")]);

        assert_eq!(
            resolved_key_code(&ime, &azerty, SELECT_ALL),
            Some(0),
            "the ASCII-capable layout answers for the IME instead of the ANSI table"
        );
        assert_eq!(resolved_key_code(&ime, &azerty, PASTE), Some(9));
    }

    #[test]
    fn a_shortcut_prefers_the_layout_that_switches_under_command() {
        let plain = layout_of(&[(47, "v")]);
        let command = layout_of(&[(9, "v")]);

        assert_eq!(resolved_key_code(&command, &plain, PASTE), Some(9));
        assert_eq!(
            resolved_key_code(layout_of(&[]), &plain, PASTE),
            Some(47),
            "a layout without a command layer falls back to the plain one"
        );
    }

    #[test]
    fn the_first_key_typing_the_letter_wins() {
        let presses = layout_of(&[(19, "q"), (47, "v"), (54, "v")]);

        assert_eq!(typed_key_code(&presses, PASTE), Some(47));
    }

    #[test]
    fn a_letter_the_layout_does_not_type_is_absent() {
        assert_eq!(typed_key_code(layout_of(&[]), PASTE), None);
        assert_eq!(typed_key_code(layout_of(&[(9, "k")]), PASTE), None);
    }

    #[test]
    fn ansi_key_codes_are_the_fallback_of_last_resort() {
        assert_eq!(
            ANSI_KEY_CODES,
            [('a', 0), ('c', 8), ('v', 9)],
            "the key codes every Mac layout keeps for a, c and v"
        );
        assert_eq!(ansi_key_code('A'), Some(0));
        assert_eq!(ansi_key_code('x'), None);
    }

    #[test]
    fn a_main_queue_answer_is_used_as_it_comes() {
        assert_eq!(answer_key_code(Some(Some(47)), PASTE), Some(47));
        assert_eq!(answer_key_code(Some(Some(0)), SELECT_ALL), Some(0));
    }

    #[test]
    fn an_answer_that_never_arrives_leaves_the_ansi_key_code() {
        assert_eq!(
            answer_key_code(None, PASTE),
            Some(9),
            "a main queue that does not answer within the limit still pastes"
        );
        assert_eq!(
            answer_key_code(Some(None), COPY),
            Some(8),
            "a layout without the letter still copies"
        );
        assert_eq!(
            answer_key_code(None, 'x'),
            None,
            "a shortcut without an ANSI key code has no fallback"
        );
    }

    #[test]
    fn a_grant_is_asked_for_once_per_process() {
        let prompted = AtomicBool::new(false);

        assert!(claim(&prompted), "the first caller asks");
        assert!(!claim(&prompted), "a second tick does not ask again");
        assert!(!claim(&prompted));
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
        assert_eq!(
            shortcut_gap(Some("")),
            LOCAL_GAP,
            "an empty name is not remote"
        );
    }

    #[test]
    fn the_local_pace_cuts_the_paste_shortcut_below_ten_milliseconds() {
        assert!(LOCAL_GAP * 3 < Duration::from_millis(10));
        assert_eq!(REMOTE_GAP * 3, Duration::from_millis(45));
    }
}
