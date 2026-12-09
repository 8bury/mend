use std::thread;
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSWorkspace;

use crate::Error;
use crate::job::{CLIPBOARD_RESTORE_DELAY, ClipboardJob, put_back_after_paste, warn};
use crate::macos::{clipboard, keys};
use crate::terminal;

pub(crate) struct Job {
    plan: terminal::Plan,
    app: Option<String>,
}

impl Job {
    pub(crate) fn new() -> Self {
        let app = frontmost_bundle_id();
        Self {
            plan: terminal::plan(app.as_deref()),
            app,
        }
    }

    fn gap(&self) -> Duration {
        keys::shortcut_gap(self.app.as_deref())
    }
}

pub(crate) fn frontmost_bundle_id() -> Option<String> {
    autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()?
            .bundleIdentifier()
            .map(|id| id.to_string())
    })
}

#[derive(Debug, Eq, PartialEq)]
enum AfterPaste {
    LeaveAlone,
    Restore,
    KeepText,
}

fn after_paste(holds: Result<bool, Error>, read: Option<bool>) -> AfterPaste {
    match holds {
        Ok(false) => AfterPaste::LeaveAlone,
        _ if read == Some(false) => AfterPaste::KeepText,
        _ => AfterPaste::Restore,
    }
}

impl ClipboardJob for Job {
    type Snapshot = clipboard::Snapshot;

    fn begin(&mut self) -> Result<Option<Self::Snapshot>, Error> {
        clipboard::snapshot().map(Some)
    }

    fn clear(&mut self) -> Result<(), Error> {
        clipboard::clear()
    }

    fn select_all(&mut self) -> Result<bool, Error> {
        if !self.plan.select_all {
            return Ok(false);
        }
        keys::wait_for_modifier_release()?;
        keys::post_command(keys::SELECT_ALL, self.gap())?;
        Ok(true)
    }

    fn copy_selection(&mut self) -> Result<(), Error> {
        keys::wait_for_modifier_release()?;
        keys::post_command(keys::COPY, self.gap())
    }

    fn clipboard_text(&mut self) -> Result<Option<String>, Error> {
        clipboard::text()
    }

    fn generation(&mut self) -> Result<Option<u64>, Error> {
        clipboard::change_count().map(Some)
    }

    fn paste(&mut self, text: &str, original: Option<Self::Snapshot>) -> Result<(), Error> {
        if text.trim().is_empty() {
            return Err(Error::Failed(
                "refusing to paste an empty replacement".into(),
            ));
        }
        keys::wait_for_modifier_release()?;
        let Some(original) = original else {
            clipboard::write_text(text, true)?;
            keys::post_command(keys::PASTE, self.gap())?;
            return Ok(());
        };
        let deadline = Instant::now() + clipboard::PASTE_READ_DEADLINE;
        let offered = if clipboard::reads_can_be_served() {
            clipboard::offer(text).ok()
        } else {
            None
        };
        let written = match &offered {
            Some(offer) => offer.written(),
            None => clipboard::write_text(text, true)?,
        };
        keys::post_command(keys::PASTE, self.gap())?;
        thread::sleep(CLIPBOARD_RESTORE_DELAY);
        let read = offered
            .as_ref()
            .map(|offer| offer.await_read(deadline, clipboard::reads_can_be_served));
        let holds = clipboard::change_count().map(|current| current == written);
        match after_paste(holds, read) {
            AfterPaste::LeaveAlone => {}
            AfterPaste::Restore => {
                if let Some(problem) =
                    put_back_after_paste(Ok(true), || clipboard::restore(&original))
                {
                    warn(problem);
                }
            }
            AfterPaste::KeepText => {
                if let Err(problem) = clipboard::write_text(text, true) {
                    warn(problem);
                }
            }
        }
        Ok(())
    }

    fn restore(&mut self, snapshot: Self::Snapshot) -> Result<(), Error> {
        clipboard::restore(&snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paste_that_was_read_puts_the_old_clipboard_back() {
        assert_eq!(
            after_paste(Ok(true), Some(true)),
            AfterPaste::Restore,
            "the target has the text, so the clipboard can go back"
        );
        assert_eq!(
            after_paste(Ok(true), None),
            AfterPaste::Restore,
            "a paste that was written out is restored on the timer"
        );
    }

    #[test]
    fn a_paste_nobody_read_is_left_on_the_clipboard() {
        assert_eq!(
            after_paste(Ok(true), Some(false)),
            AfterPaste::KeepText,
            "the correction must not be thrown away with the clipboard"
        );
    }

    #[test]
    fn a_clipboard_that_is_no_longer_ours_is_left_alone() {
        assert_eq!(after_paste(Ok(false), Some(false)), AfterPaste::LeaveAlone);
        assert_eq!(after_paste(Ok(false), Some(true)), AfterPaste::LeaveAlone);
        assert_eq!(after_paste(Ok(false), None), AfterPaste::LeaveAlone);
    }

    #[test]
    fn an_unreadable_clipboard_is_treated_as_ours() {
        assert_eq!(
            after_paste(Err(Error::Failed("unreadable".into())), Some(true)),
            AfterPaste::Restore
        );
        assert_eq!(
            after_paste(Err(Error::Failed("unreadable".into())), Some(false)),
            AfterPaste::KeepText
        );
    }
}
