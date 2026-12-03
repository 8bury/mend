use crate::Error;
use crate::job::{ClipboardJob, cancel_job, capture_job, replace_job};
use crate::linux::clipboard::{self, Snapshot};
use crate::linux::paste::Job;

use super::Held;

impl ClipboardJob for Job {
    type Snapshot = Snapshot;

    fn begin(&mut self) -> Result<Option<Snapshot>, Error> {
        Job::begin(self)
    }

    fn clear(&mut self) -> Result<(), Error> {
        Job::clear(self)
    }

    fn can_clear(&mut self) -> bool {
        Job::can_clear(self)
    }

    fn select_all(&mut self) -> Result<bool, Error> {
        Job::select_all(self)
    }

    fn copy_selection(&mut self) -> Result<(), Error> {
        Job::copy_selection(self)
    }

    fn clipboard_text(&mut self) -> Result<Option<String>, Error> {
        Job::clipboard_text(self)
    }

    fn generation(&mut self) -> Result<Option<u64>, Error> {
        Job::generation(self)
    }

    fn paste(&mut self, text: &str, original: Option<Snapshot>) -> Result<(), Error> {
        Job::paste_over(self, text, original)
    }

    fn restore(&mut self, snapshot: Snapshot) -> Result<(), Error> {
        Job::restore(self, snapshot)
    }
}

pub(super) fn capture() -> Result<(String, Held), Error> {
    clipboard::begin_capture();
    let mut job = Job::new()?;
    let selection = job.selection();
    let (text, snapshot) = capture_job(&mut job, crate::job::TIMING)?;
    Ok((
        text,
        Held {
            selection,
            snapshot,
        },
    ))
}

pub(super) fn replace(original: String, held: Held, text: &str) -> Result<(), Error> {
    let mut job = Job::for_selection(held.selection)?;
    replace_job(&mut job, &original, text, held.snapshot, crate::job::TIMING)
}

pub(super) fn cancel(held: Held) -> Result<(), Error> {
    let mut job = Job::for_selection(held.selection)?;
    cancel_job(&mut job, held.snapshot)
}
