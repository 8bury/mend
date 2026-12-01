use std::io::ErrorKind;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use xkbcommon::xkb;

pub(crate) type Group = Vec<(u16, u32)>;
pub(crate) type Groups = Vec<Group>;

const EVDEV_OFFSET: u32 = 8;
const TIMEOUT: Duration = Duration::from_millis(250);
const MAX_KEYMAP: usize = 4 * 1024 * 1024;

pub(crate) fn read() -> Option<Groups> {
    let connection = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<Seat>(&connection).ok()?;
    let handle = queue.handle();
    let _seat: WlSeat = globals
        .bind(&handle, 1..=WlSeat::interface().version, ())
        .ok()?;
    let mut state = Seat::default();
    wait(&connection, &mut queue, &mut state)?;
    release(&mut state);
    let (fd, size) = state.keymap?;
    parse_keymap(&fd, size)
}

fn wait(connection: &Connection, queue: &mut EventQueue<Seat>, state: &mut Seat) -> Option<()> {
    let backend = connection.backend();
    let deadline = Instant::now() + TIMEOUT;
    loop {
        queue.dispatch_pending(state).ok()?;
        if state.keymap.is_some() {
            return Some(());
        }
        if state.no_keyboard {
            return None;
        }
        if state.keyboard.is_some() && !state.sync_asked {
            connection.display().sync(&queue.handle(), ());
            state.sync_asked = true;
        }
        if state.synced || Instant::now() >= deadline {
            return None;
        }
        connection.flush().ok()?;
        if !readable(backend.poll_fd(), deadline) {
            return None;
        }
        let guard = connection.prepare_read()?;
        let _ = guard.read();
    }
}

fn readable(fd: std::os::fd::BorrowedFd<'_>, deadline: Instant) -> bool {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return false;
    }
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let timeout = remaining.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
    let ready = unsafe { libc::poll(&mut poll, 1, timeout) };
    if ready < 0 {
        return std::io::Error::last_os_error().kind() == ErrorKind::Interrupted;
    }
    ready > 0
}

fn release(state: &mut Seat) {
    if let Some(keyboard) = state.keyboard.take()
        && keyboard.version() >= 3
    {
        keyboard.release();
    }
}

fn parse_keymap(fd: &OwnedFd, size: u32) -> Option<Groups> {
    let size = usize::try_from(size)
        .ok()
        .filter(|size| (1..=MAX_KEYMAP).contains(size))?;
    let mut bytes = vec![0; size];
    std::fs::File::from(fd.try_clone().ok()?)
        .read_exact_at(&mut bytes, 0)
        .ok()?;
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    parse(std::str::from_utf8(&bytes).ok()?)
}

fn parse(text: &str) -> Option<Groups> {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let keymap = xkb::Keymap::new_from_string(
        &context,
        text.to_owned(),
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )?;
    let mut groups = Groups::new();
    for layout in 0..keymap.num_layouts() {
        let mut keys = Group::new();
        for raw in keymap.min_keycode().raw()..=keymap.max_keycode().raw() {
            let Some(code) = raw
                .checked_sub(EVDEV_OFFSET)
                .and_then(|code| u16::try_from(code).ok())
            else {
                continue;
            };
            let symbols = keymap.key_get_syms_by_level(xkb::Keycode::new(raw), layout, 0);
            let Some(keysym) = symbols.first() else {
                continue;
            };
            keys.push((code, keysym.raw()));
        }
        if !keys.is_empty() {
            groups.push(keys);
        }
    }
    (!groups.is_empty()).then_some(groups)
}

pub(crate) fn resolve(groups: &Groups, keysym: u32) -> Option<u16> {
    let mut agreed = None;
    for group in groups {
        let mut codes = group
            .iter()
            .filter(|(_, symbol)| *symbol == keysym)
            .map(|(code, _)| *code);
        let Some(code) = codes.next() else {
            continue;
        };
        if codes.next().is_some() {
            return None;
        }
        match agreed {
            Some(agreed) if agreed != code => return None,
            _ => agreed = Some(code),
        }
    }
    agreed
}

pub(crate) fn anywhere(groups: &Groups, keysym: u32) -> bool {
    groups
        .iter()
        .any(|group| group.iter().any(|(_, symbol)| *symbol == keysym))
}

pub(crate) fn every_group(groups: &Groups, code: u16, keysym: u32) -> bool {
    !groups.is_empty()
        && groups.iter().all(|group| {
            group
                .iter()
                .any(|(key, symbol)| *key == code && *symbol == keysym)
        })
}

#[derive(Default)]
struct Seat {
    keyboard: Option<WlKeyboard>,
    no_keyboard: bool,
    sync_asked: bool,
    synced: bool,
    keymap: Option<(OwnedFd, u32)>,
}

impl Dispatch<WlRegistry, GlobalListContents> for Seat {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for Seat {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities } = event
            && let Ok(capabilities) = capabilities.into_result()
        {
            state.no_keyboard = !capabilities.contains(wl_seat::Capability::Keyboard);
            if state.no_keyboard {
                state.keyboard = None;
            } else if state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(handle, ()));
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Seat {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Keymap { format, fd, size } = event
            && matches!(format.into_result(), Ok(wl_keyboard::KeymapFormat::XkbV1))
        {
            state.keymap = Some((fd, size));
        }
    }
}

impl Dispatch<WlCallback, ()> for Seat {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.synced = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_A: u16 = 30;
    const KEY_C: u16 = 46;
    const KEY_V: u16 = 47;
    const KEY_Q: u16 = 16;
    const KEY_DOT: u16 = 52;
    const KEY_LEFTCTRL: u16 = 29;
    const KEY_LEFTSHIFT: u16 = 42;
    const KEY_ENTER: u16 = 28;
    const KEY_CAPSLOCK: u16 = 58;

    const XK_A: u32 = 0x61;
    const XK_C: u32 = 0x63;
    const XK_V: u32 = 0x76;
    const XK_CONTROL_L: u32 = 0xffe3;
    const XK_SHIFT_L: u32 = 0xffe1;
    const XK_CAPS_LOCK: u32 = 0xffe5;
    const XK_RETURN: u32 = 0xff0d;
    const CYRILLIC_EF: u32 = 0x6c6;
    const CYRILLIC_ES: u32 = 0x6d3;
    const CYRILLIC_EM: u32 = 0x6cd;

    fn group(keys: &[(u16, u32)]) -> Group {
        keys.to_vec()
    }

    #[test]
    fn a_letter_only_one_group_has_resolves() {
        let groups = vec![
            group(&[
                (KEY_A, CYRILLIC_EF),
                (KEY_C, CYRILLIC_ES),
                (KEY_V, CYRILLIC_EM),
            ]),
            group(&[(KEY_A, XK_A), (KEY_C, XK_C), (KEY_V, XK_V)]),
        ];
        assert_eq!(resolve(&groups, XK_V), Some(KEY_V));
    }

    #[test]
    fn dvorak_resolves_v_on_its_own_key() {
        let groups = vec![group(&[(KEY_A, XK_A), (KEY_DOT, XK_V)])];
        assert_eq!(resolve(&groups, XK_V), Some(KEY_DOT));
    }

    #[test]
    fn azerty_resolves_a_on_the_q_key() {
        let groups = vec![group(&[(KEY_Q, XK_A), (KEY_V, XK_V)])];
        assert_eq!(resolve(&groups, XK_A), Some(KEY_Q));
    }

    #[test]
    fn disagreeing_groups_fall_back_to_no_code() {
        let groups = vec![
            group(&[(KEY_A, XK_A), (KEY_V, XK_V)]),
            group(&[(KEY_A, XK_A), (KEY_DOT, XK_V)]),
        ];
        assert_eq!(resolve(&groups, XK_V), None);
        assert_eq!(resolve(&groups, XK_A), Some(KEY_A));

        let doubled = vec![group(&[(KEY_V, XK_V), (KEY_DOT, XK_V)])];
        assert_eq!(resolve(&doubled, XK_V), None);
    }

    #[test]
    fn a_letter_no_group_has_resolves_to_nothing() {
        let groups = vec![group(&[(KEY_Q, XK_A)])];
        assert_eq!(resolve(&groups, XK_V), None);
    }

    #[test]
    fn a_letter_is_anywhere_only_when_a_group_types_it() {
        let translated = vec![
            group(&[(KEY_A, CYRILLIC_EF), (KEY_V, CYRILLIC_EM)]),
            group(&[(KEY_A, XK_A), (KEY_V, XK_V)]),
        ];
        assert!(anywhere(&translated, XK_V));
        assert!(anywhere(&translated, CYRILLIC_EM));
        assert!(!anywhere(&translated, XK_C));

        let disagreeing = vec![group(&[(KEY_V, XK_V)]), group(&[(KEY_DOT, XK_V)])];
        assert!(anywhere(&disagreeing, XK_V));
        assert_eq!(resolve(&disagreeing, XK_V), None);
    }

    #[test]
    fn a_moved_modifier_fails_the_fixed_key_check() {
        let swapped = vec![group(&[
            (KEY_LEFTCTRL, XK_CAPS_LOCK),
            (KEY_CAPSLOCK, XK_CONTROL_L),
            (KEY_V, XK_V),
        ])];
        assert!(!every_group(&swapped, KEY_LEFTCTRL, XK_CONTROL_L));
        assert!(every_group(&swapped, KEY_CAPSLOCK, XK_CONTROL_L));

        let plain = vec![group(&[
            (KEY_LEFTCTRL, XK_CONTROL_L),
            (KEY_LEFTSHIFT, XK_SHIFT_L),
            (KEY_ENTER, XK_RETURN),
        ])];
        assert!(every_group(&plain, KEY_LEFTCTRL, XK_CONTROL_L));
        assert!(every_group(&plain, KEY_ENTER, XK_RETURN));
        let mixed = vec![plain[0].clone(), swapped[0].clone()];
        assert!(!every_group(&mixed, KEY_LEFTCTRL, XK_CONTROL_L));
    }

    const KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes "test" {
        minimum = 8;
        maximum = 255;
        <A> = 38;
        <C> = 54;
        <V> = 55;
        <RTRN> = 36;
        <LCTL> = 37;
        <LFSH> = 50;
    };
    xkb_types "test" {
        type "ONE_LEVEL" {
            modifiers = None;
            map[None] = Level1;
            level_name[Level1] = "Any";
        };
    };
    xkb_compatibility "test" { };
    xkb_symbols "test" {
        key <A> { [ a ] };
        key <C> { [ c ] };
        key <V> { [ v ] };
        key <RTRN> { [ Return ] };
        key <LCTL> { [ Control_L ] };
        key <LFSH> { [ Shift_L ] };
    };
};
"#;

    #[test]
    fn the_same_keymap_fd_reads_twice() {
        let path = std::env::temp_dir().join(format!("mend-keymap-{}", std::process::id()));
        let mut bytes = KEYMAP.as_bytes().to_vec();
        bytes.push(0);
        std::fs::write(&path, &bytes).unwrap();
        let size = u32::try_from(bytes.len()).unwrap();
        let fd = OwnedFd::from(std::fs::File::open(&path).unwrap());

        let first = parse_keymap(&fd, size);
        let second = parse_keymap(&fd, size);
        let _ = std::fs::remove_file(&path);

        assert_eq!(first, second);
        let groups = first.expect("the inline keymap parses");
        assert_eq!(resolve(&groups, XK_V), Some(KEY_V));
        assert!(every_group(&groups, KEY_LEFTCTRL, XK_CONTROL_L));
    }
}
