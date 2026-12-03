use std::thread;

use crate::Error;
use crate::job::{CLIPBOARD_RESTORE_DELAY, ClipboardJob, put_back_after_paste, warn};
use crate::terminal;
use crate::windows::{clipboard, front, keys};

pub(crate) struct Job {
    plan: terminal::Plan,
}

impl Job {
    pub(crate) fn new() -> Self {
        Self {
            plan: terminal::plan(front::foreground_application().as_deref()),
        }
    }
}

impl ClipboardJob for Job {
    type Snapshot = clipboard::Snapshot;

    fn begin(&mut self) -> Result<Option<Self::Snapshot>, Error> {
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
        clipboard::set_text(text)?;
        let written = clipboard::sequence();
        keys::chord(keys::PASTE, self.plan.shifted)?;
        let Some(original) = original else {
            warn(Error::Failed(
                "the clipboard could not be saved before the paste, so it now holds the replacement text"
                    .into(),
            ));
            return Ok(());
        };
        thread::sleep(CLIPBOARD_RESTORE_DELAY);
        let holds = Ok(clipboard::sequence() == written);
        if let Some(problem) = put_back_after_paste(holds, || clipboard::restore(&original)) {
            warn(problem);
        }
        Ok(())
    }

    fn restore(&mut self, snapshot: Self::Snapshot) -> Result<(), Error> {
        clipboard::restore(&snapshot)
    }
}
