use std::cell::RefCell;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use crate::Error;
use crate::job::{CLIPBOARD_RESTORE_DELAY, ClipboardJob, put_back_after_paste, warn};
use crate::terminal;
use crate::windows::{clipboard, front, keys};

const REMOTE_DESKTOP_PASTE_DELAY: Duration = Duration::from_millis(400);
const REMOTE_DESKTOP_RESTORE_DELAY: Duration = Duration::from_secs(3);
const REMOTE_DESKTOP_STEMS: [&str; 2] = ["mstsc", "msrdc"];

static RESTORE: Mutex<Restores> = Mutex::new(Restores::new());

thread_local! {
    static APPLICATION: RefCell<Option<Option<String>>> = const { RefCell::new(None) };
}

pub(crate) struct Job {
    plan: terminal::Plan,
}

impl Job {
    pub(crate) fn new() -> Self {
        Self {
            plan: terminal::plan(remember_application().as_deref()),
        }
    }
}

impl ClipboardJob for Job {
    type Snapshot = clipboard::Snapshot;

    fn begin(&mut self) -> Result<Option<Self::Snapshot>, Error> {
        remember_application();
        let current = clipboard::sequence();
        if let Some(snapshot) = restores().adopt(|written| written == current) {
            return Ok(Some(snapshot));
        }
        Ok(clipboard::snapshot().ok())
    }

    fn clear(&mut self) -> Result<(), Error> {
        clipboard::clear()
    }

    fn select_all(&mut self) -> Result<bool, Error> {
        if !self.plan.select_all {
            return Ok(false);
        }
        keys::wait_for_modifier_release()?;
        keys::chord(keys::SELECT_ALL, false)?;
        Ok(true)
    }

    fn copy_selection(&mut self) -> Result<(), Error> {
        keys::wait_for_modifier_release()?;
        keys::chord(keys::COPY, self.plan.shifted)
    }

    fn clipboard_text(&mut self) -> Result<Option<String>, Error> {
        clipboard::text()
    }

    fn generation(&mut self) -> Result<Option<u64>, Error> {
        Ok(Some(u64::from(clipboard::sequence())))
    }

    fn paste(&mut self, text: &str, original: Option<Self::Snapshot>) -> Result<(), Error> {
        if text.trim().is_empty() {
            return Err(Error::Failed(
                "refusing to paste an empty replacement".into(),
            ));
        }
        keys::wait_for_modifier_release()?;
        let remote_desktop = is_remote_desktop(application().as_deref());
        clipboard::set_transient_text(text)?;
        let written = clipboard::sequence();
        if remote_desktop {
            thread::sleep(REMOTE_DESKTOP_PASTE_DELAY);
        }
        keys::chord(keys::PASTE, self.plan.shifted)?;
        if original.is_none() {
            warn(Error::Failed(
                "the clipboard could not be saved before the paste, so it now holds the replacement text"
                    .into(),
            ));
        }
        let generation = restores().register(original, written);
        let delay = restore_delay(remote_desktop);
        thread::spawn(move || {
            thread::sleep(delay);
            restore_after_paste(generation);
        });
        Ok(())
    }

    fn restore(&mut self, snapshot: Self::Snapshot) -> Result<(), Error> {
        clipboard::restore(&snapshot)
    }
}

fn application() -> Option<String> {
    if let Some(cached) = APPLICATION.with(|cached| cached.borrow().clone()) {
        return cached;
    }
    remember_application()
}

fn remember_application() -> Option<String> {
    let application = front::foreground_application();
    APPLICATION.with(|cached| *cached.borrow_mut() = Some(application.clone()));
    application
}

fn is_remote_desktop(application: Option<&str>) -> bool {
    application
        .map(stem)
        .is_some_and(|stem| REMOTE_DESKTOP_STEMS.contains(&stem.as_str()))
}

fn stem(application: &str) -> String {
    let file = application
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(application);
    let lowered = file.trim().to_ascii_lowercase();
    match lowered.strip_suffix(".exe") {
        Some(stem) => stem.to_owned(),
        None => lowered,
    }
}

fn restore_delay(remote_desktop: bool) -> Duration {
    if remote_desktop {
        REMOTE_DESKTOP_RESTORE_DELAY
    } else {
        CLIPBOARD_RESTORE_DELAY
    }
}

fn restores() -> MutexGuard<'static, Restores> {
    RESTORE.lock().unwrap_or_else(|error| error.into_inner())
}

fn restore_after_paste(generation: u64) {
    let Some((snapshot, written)) = restores().pending(generation) else {
        return;
    };
    let holds = Ok(clipboard::sequence() == written);
    if let Some(problem) = put_back_after_paste(holds, || clipboard::restore(&snapshot)) {
        warn(problem);
    }
}

struct Restores {
    generation: u64,
    pending: Option<Pending>,
}

struct Pending {
    snapshot: Option<clipboard::Snapshot>,
    written: u32,
}

impl Restores {
    const fn new() -> Self {
        Self {
            generation: 0,
            pending: None,
        }
    }

    fn register(&mut self, snapshot: Option<clipboard::Snapshot>, written: u32) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.pending = Some(Pending { snapshot, written });
        self.generation
    }

    fn adopt(&mut self, holds: impl FnOnce(u32) -> bool) -> Option<clipboard::Snapshot> {
        self.generation = self.generation.wrapping_add(1);
        let pending = self.pending.take()?;
        if holds(pending.written) {
            pending.snapshot
        } else {
            None
        }
    }

    fn pending(&mut self, generation: u64) -> Option<(clipboard::Snapshot, u32)> {
        if self.generation != generation {
            return None;
        }
        let Pending { snapshot, written } = self.pending.take()?;
        snapshot.map(|snapshot| (snapshot, written))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(text: &str) -> clipboard::Snapshot {
        clipboard::for_test(text.as_bytes())
    }

    #[test]
    fn a_restore_fires_once_and_keeps_the_mark_it_must_still_hold() {
        let mut restores = Restores::new();
        let generation = restores.register(Some(saved("original")), 11);

        assert_eq!(restores.pending(generation), Some((saved("original"), 11)));
        assert_eq!(restores.pending(generation), None);
    }

    #[test]
    fn an_older_restore_leaves_the_newer_paste_alone() {
        let mut restores = Restores::new();
        let first = restores.register(Some(saved("original")), 11);
        let second = restores.register(Some(saved("original")), 12);

        assert_ne!(first, second);
        assert_eq!(restores.pending(first), None);
        assert_eq!(
            restores.pending(second),
            Some((saved("original"), 12)),
            "the newer paste still restores"
        );
    }

    #[test]
    fn a_capture_during_a_pending_restore_keeps_the_earlier_original() {
        let mut restores = Restores::new();
        let generation = restores.register(Some(saved("original")), 11);

        assert_eq!(
            restores.adopt(|written| written == 11),
            Some(saved("original"))
        );
        assert_eq!(
            restores.pending(generation),
            None,
            "an adopted restore must not fire again"
        );
    }

    #[test]
    fn a_capture_after_someone_else_copied_takes_a_new_snapshot() {
        let mut restores = Restores::new();
        restores.register(Some(saved("original")), 11);

        assert_eq!(restores.adopt(|written| written == 15), None);
    }

    #[test]
    fn an_unreadable_clipboard_restores_nothing() {
        let mut restores = Restores::new();
        let generation = restores.register(None, 11);

        assert_eq!(restores.pending(generation), None);
    }

    #[test]
    fn remote_desktop_clients_get_the_slower_paste() {
        for client in [
            r"C:\Windows\System32\mstsc.exe",
            r"C:\Program Files\Remote Desktop\msrdc.exe",
            r"C:\Windows\System32\MSTSC.EXE",
        ] {
            assert!(is_remote_desktop(Some(client)), "{client}");
        }
        for app in [
            r"C:\Program Files\Microsoft VS Code\Code.exe",
            r"C:\Windows\System32\notepad.exe",
            "mstsc-old",
        ] {
            assert!(!is_remote_desktop(Some(app)), "{app}");
        }
        assert!(!is_remote_desktop(None));
    }

    #[test]
    fn a_remote_paste_keeps_the_clipboard_longer_than_a_local_one() {
        assert_eq!(restore_delay(true), REMOTE_DESKTOP_RESTORE_DELAY);
        assert_eq!(restore_delay(false), CLIPBOARD_RESTORE_DELAY);
        assert!(REMOTE_DESKTOP_RESTORE_DELAY > CLIPBOARD_RESTORE_DELAY);
        assert!(REMOTE_DESKTOP_PASTE_DELAY > Duration::ZERO);
    }
}
