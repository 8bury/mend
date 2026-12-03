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
    let selection = held.selection;
    let mut snapshot = held.snapshot;
    let mut job = reopen(selection, &mut snapshot, || Job::for_selection(selection))?;
    replace_job(&mut job, &original, text, snapshot, crate::job::TIMING)
}

pub(super) fn cancel(held: Held) -> Result<(), Error> {
    let selection = held.selection;
    let mut snapshot = held.snapshot;
    let mut job = reopen(selection, &mut snapshot, || Job::for_selection(selection))?;
    cancel_job(&mut job, snapshot)
}

trait Restorable {
    fn restore(self, snapshot: Snapshot) -> Result<(), Error>;
}

impl Restorable for clipboard::Selection {
    fn restore(self, snapshot: Snapshot) -> Result<(), Error> {
        clipboard::Selection::restore(self, snapshot)
    }
}

fn reopen<T>(
    selection: impl Restorable,
    snapshot: &mut Option<Snapshot>,
    open: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Error> {
    match open() {
        Ok(job) => Ok(job),
        Err(error) => {
            if let Some(snapshot) = snapshot.take() {
                let _ = selection.restore(snapshot);
            }
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Clipboard {
        restored: RefCell<Vec<Snapshot>>,
    }

    impl Restorable for &Clipboard {
        fn restore(self, snapshot: Snapshot) -> Result<(), Error> {
            self.restored.borrow_mut().push(snapshot);
            Ok(())
        }
    }

    fn unopened() -> Error {
        Error::Failed("the clipboard could not be opened".into())
    }

    #[test]
    fn a_job_that_cannot_open_puts_the_clipboard_back_before_failing() {
        let clipboard = Clipboard::default();
        let mut snapshot = Some(Snapshot::Empty);

        let error = reopen(&clipboard, &mut snapshot, || Err::<(), Error>(unopened())).unwrap_err();

        assert_eq!(error.to_string(), unopened().to_string());
        assert_eq!(clipboard.restored.borrow().as_slice(), [Snapshot::Empty]);
        assert_eq!(snapshot, None, "the snapshot is put back once");
    }

    #[test]
    fn a_job_that_opens_keeps_the_snapshot_for_the_paste() {
        let clipboard = Clipboard::default();
        let mut snapshot = Some(Snapshot::Empty);

        let opened = reopen(&clipboard, &mut snapshot, || Ok::<_, Error>(7));

        assert_eq!(opened.unwrap(), 7);
        assert_eq!(snapshot, Some(Snapshot::Empty));
        assert!(clipboard.restored.borrow().is_empty());
    }

    #[test]
    fn a_clipboard_with_nothing_saved_is_left_alone() {
        let clipboard = Clipboard::default();
        let mut snapshot = None;

        assert!(reopen(&clipboard, &mut snapshot, || Err::<(), Error>(unopened())).is_err());

        assert!(clipboard.restored.borrow().is_empty());
    }
}
