use std::thread;
use std::time::Duration;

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
        let written = clipboard::write_text(text, true)?;
        keys::post_command(keys::PASTE, self.gap())?;
        let Some(original) = original else {
            return Ok(());
        };
        thread::sleep(CLIPBOARD_RESTORE_DELAY);
        let holds = clipboard::change_count().map(|current| current == written);
        if let Some(problem) = put_back_after_paste(holds, || clipboard::restore(&original)) {
            warn(problem);
        }
        Ok(())
    }

    fn restore(&mut self, snapshot: Self::Snapshot) -> Result<(), Error> {
        clipboard::restore(&snapshot)
    }
}
