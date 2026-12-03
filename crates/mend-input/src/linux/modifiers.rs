use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::thread;
use std::time::Duration;

use crate::Error;
use crate::job::{MODIFIER_WAIT_LIMIT, wait_for_modifiers};

pub(crate) const SHORTCUT_GRACE: Duration = Duration::from_millis(400);

const INPUT_DIR: &str = "/dev/input";
const KEY_BYTES: usize = 0x300 / 8;
const KEY_EVENTS: usize = 1;
const MODIFIER_KEYS: &[usize] = &[29, 42, 54, 56, 97, 100, 125, 126];

pub(crate) fn settle(grace: Duration) -> Result<(), Error> {
    let devices = keyboards();
    if devices.is_empty() {
        thread::sleep(grace);
        return Ok(());
    }
    wait_for_modifiers(MODIFIER_WAIT_LIMIT, || {
        Ok(devices
            .iter()
            .any(|device| pressed_keys(device).is_some_and(|keys| any_modifier(&keys))))
    })
}

fn keyboards() -> Vec<File> {
    let Ok(entries) = fs::read_dir(INPUT_DIR) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("event"))
        .filter_map(|entry| {
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(entry.path())
                .ok()
        })
        .filter(|device| pressed_keys(device).is_some())
        .filter(|device| capabilities(device).is_some_and(|caps| any_modifier(&caps)))
        .collect()
}

fn pressed_keys(device: &File) -> Option<[u8; KEY_BYTES]> {
    let mut keys = [0u8; KEY_BYTES];
    let result =
        unsafe { libc::ioctl(device.as_raw_fd(), eviocgkey(KEY_BYTES), keys.as_mut_ptr()) };
    (result >= 0).then_some(keys)
}

fn capabilities(device: &File) -> Option<[u8; KEY_BYTES]> {
    let mut caps = [0u8; KEY_BYTES];
    let result = unsafe {
        libc::ioctl(
            device.as_raw_fd(),
            eviocgbit(KEY_BYTES, KEY_EVENTS),
            caps.as_mut_ptr(),
        )
    };
    (result >= 0).then_some(caps)
}

fn any_modifier(keys: &[u8; KEY_BYTES]) -> bool {
    MODIFIER_KEYS
        .iter()
        .any(|&code| keys[code / 8] & (1 << (code % 8)) != 0)
}

const fn eviocgkey(len: usize) -> libc::c_ulong {
    const IOC_READ: libc::c_ulong = 2;
    (IOC_READ << 30) | ((len as libc::c_ulong) << 16) | ((b'E' as libc::c_ulong) << 8) | 0x18
}

const fn eviocgbit(len: usize, event: usize) -> libc::c_ulong {
    const IOC_READ: libc::c_ulong = 2;
    (IOC_READ << 30)
        | ((len as libc::c_ulong) << 16)
        | ((b'E' as libc::c_ulong) << 8)
        | (0x20 + event as libc::c_ulong)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(codes: &[usize]) -> [u8; KEY_BYTES] {
        let mut keys = [0u8; KEY_BYTES];
        for &code in codes {
            keys[code / 8] |= 1 << (code % 8);
        }
        keys
    }

    #[test]
    fn the_key_state_request_matches_the_kernel_number() {
        assert_eq!(eviocgkey(KEY_BYTES), 0x8060_4518);
    }

    #[test]
    fn a_held_control_or_alt_counts_as_a_modifier() {
        assert!(any_modifier(&with(&[29])));
        assert!(any_modifier(&with(&[56])));
        assert!(any_modifier(&with(&[100])));
        assert!(any_modifier(&with(&[125])));
    }

    #[test]
    fn plain_keys_are_not_modifiers() {
        assert!(!any_modifier(&with(&[])));
        assert!(!any_modifier(&with(&[30, 46, 50])));
    }

    #[test]
    fn the_key_capability_request_matches_the_kernel_number() {
        assert_eq!(eviocgbit(KEY_BYTES, KEY_EVENTS), 0x8060_4521);
    }

    #[test]
    fn a_pointer_or_a_switch_is_not_a_keyboard() {
        assert!(!any_modifier(&with(&[272, 273, 274, 275, 276])));
        assert!(!any_modifier(&with(&[116, 143])));
    }
}
