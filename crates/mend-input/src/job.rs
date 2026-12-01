use std::thread;
use std::time::{Duration, Instant};

use crate::Error;

const SELECT_SETTLE: Duration = Duration::from_millis(30);
const COPY_SETTLE: Duration = Duration::from_millis(40);
const COPY_DEADLINE: Duration = Duration::from_millis(600);
const COPY_POLL: Duration = Duration::from_millis(40);

pub(crate) const MODIFIER_WAIT_LIMIT: Duration = Duration::from_secs(2);
pub(crate) const CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    pub(crate) select_settle: Duration,
    pub(crate) copy_settle: Duration,
    pub(crate) copy_deadline: Duration,
    pub(crate) copy_poll: Duration,
}

pub(crate) const TIMING: Timing = Timing {
    select_settle: SELECT_SETTLE,
    copy_settle: COPY_SETTLE,
    copy_deadline: COPY_DEADLINE,
    copy_poll: COPY_POLL,
};

pub(crate) trait ClipboardJob {
    type Snapshot: Clone;

    fn begin(&mut self) -> Result<Option<Self::Snapshot>, Error>;
    fn clear(&mut self) -> Result<(), Error>;
    fn select_all(&mut self) -> Result<bool, Error>;
    fn copy_selection(&mut self) -> Result<(), Error>;
    fn clipboard_text(&mut self) -> Result<Option<String>, Error>;
    fn generation(&mut self) -> Result<Option<u64>, Error>;
    fn paste(&mut self, text: &str, original: Option<Self::Snapshot>) -> Result<(), Error>;
    fn restore(&mut self, snapshot: Self::Snapshot) -> Result<(), Error>;
}

pub(crate) fn capture_job<J: ClipboardJob>(
    job: &mut J,
    timing: Timing,
) -> Result<(String, Option<J::Snapshot>), Error> {
    let snapshot = job.begin()?;
    match capture_selection(job, timing) {
        Ok(text) => Ok((text, snapshot)),
        Err(error) => {
            if let Some(snapshot) = snapshot {
                put_back(job, snapshot);
            }
            Err(error)
        }
    }
}

pub(crate) fn replace_job<J: ClipboardJob>(
    job: &mut J,
    original: &str,
    text: &str,
    snapshot: Option<J::Snapshot>,
    timing: Timing,
) -> Result<(), Error> {
    let mut snapshot = snapshot;
    let result = replace_selection(job, original, text, &mut snapshot, timing);
    if let Some(snapshot) = snapshot.take() {
        put_back(job, snapshot);
    }
    result
}

pub(crate) fn cancel_job<J: ClipboardJob>(
    job: &mut J,
    snapshot: Option<J::Snapshot>,
) -> Result<(), Error> {
    match snapshot {
        Some(snapshot) => job.restore(snapshot),
        None => Ok(()),
    }
}

fn capture_selection<J: ClipboardJob>(job: &mut J, timing: Timing) -> Result<String, Error> {
    let Some(generation) = job.generation()? else {
        return capture_by_clearing(job, timing);
    };
    job.copy_selection()?;
    if let Some(text) = copied_since(job, timing, generation)? {
        return Ok(text);
    }
    if !job.select_all()? {
        return Err(Error::NothingSelected);
    }
    thread::sleep(timing.select_settle);
    let generation = job.generation()?.unwrap_or(generation);
    job.copy_selection()?;
    copied_since(job, timing, generation)?.ok_or(Error::NothingSelected)
}

fn capture_by_clearing<J: ClipboardJob>(job: &mut J, timing: Timing) -> Result<String, Error> {
    clear(job, "before copying the selection")?;
    job.copy_selection()?;
    if let Some(text) = copied_text(job, timing)? {
        return Ok(text);
    }
    if !job.select_all()? {
        return Err(Error::NothingSelected);
    }
    thread::sleep(timing.select_settle);
    job.copy_selection()?;
    copied_text(job, timing)?.ok_or(Error::NothingSelected)
}

fn replace_selection<J: ClipboardJob>(
    job: &mut J,
    original: &str,
    text: &str,
    snapshot: &mut Option<J::Snapshot>,
    timing: Timing,
) -> Result<(), Error> {
    let recopied = match job.generation()? {
        Some(generation) => {
            job.copy_selection()?;
            copied_since(job, timing, generation)?
        }
        None => {
            clear(job, "before re-copying the selection")?;
            job.copy_selection()?;
            copied_text(job, timing)?
        }
    };
    if recopied.as_deref() != Some(original) {
        return Err(Error::SelectionChanged);
    }
    if text.trim().is_empty() {
        return Err(Error::Failed(
            "refusing to paste an empty replacement".into(),
        ));
    }
    match snapshot.take() {
        Some(original) => {
            let backup = original.clone();
            if let Err(error) = job.paste(text, Some(original)) {
                put_back(job, backup);
                return Err(error);
            }
        }
        None => job.paste(text, None)?,
    }
    Ok(())
}

fn clear<J: ClipboardJob>(job: &mut J, when: &str) -> Result<(), Error> {
    job.clear()?;
    if job.clipboard_text()?.is_some_and(|text| !text.is_empty()) {
        return Err(Error::Failed(format!(
            "the clipboard still held text {when}"
        )));
    }
    Ok(())
}

fn copied_text<J: ClipboardJob>(job: &mut J, timing: Timing) -> Result<Option<String>, Error> {
    thread::sleep(timing.copy_settle);
    let deadline = Instant::now() + timing.copy_deadline;
    loop {
        if let Some(text) = job.clipboard_text()?
            && !text.trim().is_empty()
        {
            return Ok(Some(text));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(timing.copy_poll);
    }
}

fn copied_since<J: ClipboardJob>(
    job: &mut J,
    timing: Timing,
    generation: u64,
) -> Result<Option<String>, Error> {
    thread::sleep(timing.copy_settle);
    let deadline = Instant::now() + timing.copy_deadline;
    loop {
        if job
            .generation()?
            .is_some_and(|current| current != generation)
            && let Some(text) = job.clipboard_text()?
            && !text.trim().is_empty()
        {
            return Ok(Some(text));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(timing.copy_poll);
    }
}

fn put_back<J: ClipboardJob>(job: &mut J, snapshot: J::Snapshot) {
    let _ = job.restore(snapshot);
}

pub(crate) fn wait_for_modifiers(
    limit: Duration,
    mut held: impl FnMut() -> Result<bool, Error>,
) -> Result<(), Error> {
    let began = Instant::now();
    loop {
        if !held()? {
            return Ok(());
        }
        if began.elapsed() >= limit {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    const ORIGINAL_TEXT: &str = "before the job";

    fn timing() -> Timing {
        Timing {
            select_settle: Duration::ZERO,
            copy_settle: Duration::ZERO,
            copy_deadline: Duration::ZERO,
            copy_poll: Duration::ZERO,
        }
    }

    fn original() -> String {
        ORIGINAL_TEXT.to_owned()
    }

    #[derive(Debug)]
    struct Fake {
        snapshot: Option<String>,
        clipboard: Option<String>,
        copies: VecDeque<Option<String>>,
        clear_fails: bool,
        clear_leaves_text: bool,
        paste_fails: bool,
        selects: usize,
        select_all_allowed: bool,
        clears: usize,
        copy_calls: usize,
        pasted: Vec<String>,
        pasted_original: Option<String>,
        restored: Vec<String>,
        counted: bool,
        changes: u64,
        reowns: bool,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                snapshot: Some(original()),
                clipboard: Some(ORIGINAL_TEXT.to_owned()),
                copies: VecDeque::new(),
                clear_fails: false,
                clear_leaves_text: false,
                paste_fails: false,
                selects: 0,
                select_all_allowed: true,
                clears: 0,
                copy_calls: 0,
                pasted: Vec::new(),
                pasted_original: None,
                restored: Vec::new(),
                counted: false,
                changes: 0,
                reowns: false,
            }
        }

        fn copies(mut self, copies: &[Option<&str>]) -> Self {
            self.copies = copies.iter().map(|copy| copy.map(str::to_owned)).collect();
            self
        }

        fn counted(mut self) -> Self {
            self.counted = true;
            self
        }

        fn refilling(mut self) -> Self {
            self.clear_leaves_text = true;
            self.counted()
        }

        fn reowning(mut self) -> Self {
            self.reowns = true;
            self.counted()
        }
    }

    impl ClipboardJob for Fake {
        type Snapshot = String;

        fn begin(&mut self) -> Result<Option<Self::Snapshot>, Error> {
            Ok(self.snapshot.clone())
        }

        fn clear(&mut self) -> Result<(), Error> {
            self.clears += 1;
            if self.clear_fails {
                return Err(Error::Failed("the test clear failed".into()));
            }
            if self.clear_leaves_text {
                self.changes += 1;
            } else {
                self.clipboard = None;
            }
            Ok(())
        }

        fn select_all(&mut self) -> Result<bool, Error> {
            if !self.select_all_allowed {
                return Ok(false);
            }
            self.selects += 1;
            Ok(true)
        }

        fn copy_selection(&mut self) -> Result<(), Error> {
            self.copy_calls += 1;
            if let Some(text) = self.copies.pop_front().flatten() {
                self.clipboard = Some(text);
                self.changes += 1;
                if self.reowns {
                    self.changes += 1;
                }
            }
            Ok(())
        }

        fn clipboard_text(&mut self) -> Result<Option<String>, Error> {
            Ok(self.clipboard.clone())
        }

        fn generation(&mut self) -> Result<Option<u64>, Error> {
            Ok(self.counted.then_some(self.changes))
        }

        fn paste(&mut self, text: &str, original: Option<String>) -> Result<(), Error> {
            if self.paste_fails {
                return Err(Error::Failed("the test paste failed".into()));
            }
            self.clipboard = Some(text.to_owned());
            self.changes += 1;
            self.pasted.push(text.to_owned());
            self.pasted_original = original;
            Ok(())
        }

        fn restore(&mut self, snapshot: String) -> Result<(), Error> {
            self.restored.push(snapshot);
            Ok(())
        }
    }

    #[test]
    fn a_selected_text_is_captured_without_selecting_all() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "teh cat");
        assert_eq!(snapshot, Some(original()));
        assert_eq!(fake.selects, 0, "the selection copied on the first try");
        assert_eq!(fake.copy_calls, 1);
        assert!(fake.restored.is_empty(), "capture keeps the clipboard");
        assert_eq!(fake.clears, 1);
    }

    #[test]
    fn an_ignored_copy_selects_everything_once_and_tries_again() {
        let mut fake = Fake::new().copies(&[None, Some("the whole field")]);
        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "the whole field");
        assert_eq!(snapshot, Some(original()));
        assert_eq!(fake.selects, 1);
        assert_eq!(fake.copy_calls, 2);
        assert!(fake.restored.is_empty());
    }

    #[test]
    fn a_second_empty_copy_pastes_nothing_and_restores_the_clipboard() {
        let mut fake = Fake::new().copies(&[None, None]);
        let error = capture_job(&mut fake, timing()).unwrap_err();

        assert!(matches!(error, Error::NothingSelected), "{error:?}");
        assert_eq!(fake.selects, 1);
        assert_eq!(fake.copy_calls, 2);
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_whitespace_only_copy_counts_as_nothing_selected() {
        let mut fake = Fake::new().copies(&[Some("  \n "), Some("\t")]);
        let error = capture_job(&mut fake, timing()).unwrap_err();

        assert!(matches!(error, Error::NothingSelected), "{error:?}");
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_terminal_that_refuses_select_all_captures_nothing() {
        let mut fake = Fake::new().copies(&[None]);
        fake.select_all_allowed = false;
        let error = capture_job(&mut fake, timing()).unwrap_err();

        assert!(matches!(error, Error::NothingSelected), "{error:?}");
        assert_eq!(fake.selects, 0);
        assert_eq!(fake.copy_calls, 1);
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_clear_that_leaves_text_aborts_before_copying() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        fake.clear_leaves_text = true;
        let error = capture_job(&mut fake, timing()).unwrap_err();

        assert!(matches!(error, Error::Failed(_)), "{error:?}");
        assert_eq!(fake.selects, 0);
        assert_eq!(fake.copy_calls, 0);
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_failed_clear_restores_the_clipboard() {
        let mut fake = Fake::new();
        fake.clear_fails = true;
        let error = capture_job(&mut fake, timing()).unwrap_err();

        assert!(matches!(error, Error::Failed(_)), "{error:?}");
        assert_eq!(fake.copy_calls, 0);
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn replace_pastes_the_new_text_over_the_unchanged_selection() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(fake.pasted, ["the cat"]);
        assert_eq!(
            fake.pasted_original,
            Some(original()),
            "the paste owns the restore"
        );
        assert!(fake.restored.is_empty(), "restored only once, by the paste");
        assert_eq!(fake.copy_calls, 1);
        assert_eq!(fake.clears, 1);
    }

    #[test]
    fn a_changed_selection_is_not_replaced_and_the_clipboard_comes_back() {
        let mut fake = Fake::new().copies(&[Some("teh cat!")]);

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(matches!(result, Err(Error::SelectionChanged)), "{result:?}");
        assert!(fake.pasted.is_empty());
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_selection_that_vanished_before_replace_changed() {
        let mut fake = Fake::new().copies(&[None]);

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(matches!(result, Err(Error::SelectionChanged)), "{result:?}");
        assert!(fake.pasted.is_empty());
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_failed_paste_puts_the_original_back() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        fake.paste_fails = true;

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(matches!(result, Err(Error::Failed(_))), "{result:?}");
        assert!(fake.pasted.is_empty());
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn an_empty_replacement_is_refused_before_the_paste() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);

        let result = replace_job(&mut fake, "teh cat", "   ", Some(original()), timing());

        assert!(matches!(result, Err(Error::Failed(_))), "{result:?}");
        assert!(fake.pasted.is_empty());
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_job_without_a_snapshot_still_pastes() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);

        let result = replace_job(&mut fake, "teh cat", "the cat", None, timing());

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(fake.pasted, ["the cat"]);
        assert_eq!(fake.pasted_original, None);
        assert!(fake.restored.is_empty(), "nothing to restore");
    }

    #[test]
    fn a_capture_that_could_not_snapshot_still_reads_the_selection() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        fake.snapshot = None;

        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "teh cat");
        assert_eq!(snapshot, None);
    }

    #[test]
    fn cancel_restores_the_snapshot() {
        let mut fake = Fake::new();

        cancel_job(&mut fake, Some(original())).unwrap();

        assert_eq!(fake.restored, [original()]);
        assert!(fake.pasted.is_empty());
        assert_eq!(fake.clears, 0);
    }

    #[test]
    fn cancel_without_a_snapshot_does_nothing() {
        let mut fake = Fake::new();

        cancel_job(&mut fake, None).unwrap();

        assert!(fake.restored.is_empty());
    }

    #[test]
    fn stale_modifiers_without_a_held_shortcut_stop_holding_the_paste() {
        let start = Instant::now();
        wait_for_modifiers(Duration::from_millis(100), || Ok(true)).unwrap();
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(100));
        assert!(waited < Duration::from_secs(2));
    }

    #[test]
    fn no_modifiers_held_ends_the_wait_at_once() {
        let start = Instant::now();
        wait_for_modifiers(MODIFIER_WAIT_LIMIT, || Ok(false)).unwrap();
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn a_clipboard_that_refills_after_a_clear_still_captures() {
        let mut fake = Fake::new().refilling().copies(&[Some("teh cat")]);
        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "teh cat");
        assert_eq!(snapshot, Some(original()));
        assert_eq!(fake.clears, 0, "the clipboard is never cleared");
        assert_eq!(fake.copy_calls, 1);
        assert_eq!(fake.selects, 0);
        assert!(fake.restored.is_empty());
    }

    #[test]
    fn a_clipboard_that_refills_after_a_clear_still_replaces() {
        let mut fake = Fake::new().refilling().copies(&[Some("teh cat")]);

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(fake.clears, 0, "the clipboard is never cleared");
        assert_eq!(fake.pasted, ["the cat"]);
        assert_eq!(fake.pasted_original, Some(original()));
        assert!(fake.restored.is_empty());
    }

    #[test]
    fn a_counted_copy_is_read_without_selecting_all() {
        let mut fake = Fake::new().counted().copies(&[Some("teh cat")]);
        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "teh cat");
        assert_eq!(snapshot, Some(original()));
        assert_eq!(fake.clears, 0);
        assert_eq!(fake.copy_calls, 1);
        assert_eq!(fake.selects, 0);
    }

    #[test]
    fn a_counted_ignored_copy_selects_everything_once_and_tries_again() {
        let mut fake = Fake::new()
            .counted()
            .copies(&[None, Some("the whole field")]);
        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "the whole field");
        assert_eq!(snapshot, Some(original()));
        assert_eq!(fake.clears, 0);
        assert_eq!(fake.selects, 1);
        assert_eq!(fake.copy_calls, 2);
    }

    #[test]
    fn a_counted_clipboard_that_never_moves_has_nothing_selected() {
        let mut fake = Fake::new().counted().copies(&[None, None]);
        let error = capture_job(&mut fake, timing()).unwrap_err();

        assert!(matches!(error, Error::NothingSelected), "{error:?}");
        assert_eq!(fake.clears, 0);
        assert_eq!(fake.selects, 1);
        assert_eq!(fake.copy_calls, 2);
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_counted_whitespace_only_copy_counts_as_nothing_selected() {
        let mut fake = Fake::new().counted().copies(&[Some("  \n "), Some("\t")]);
        let error = capture_job(&mut fake, timing()).unwrap_err();

        assert!(matches!(error, Error::NothingSelected), "{error:?}");
        assert_eq!(fake.selects, 1);
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_manager_that_reowns_after_a_copy_still_yields_the_copied_text() {
        let mut fake = Fake::new().reowning().copies(&[Some("teh cat")]);
        let (text, _snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "teh cat");
        assert_eq!(fake.copy_calls, 1);
    }

    #[test]
    fn a_counted_selection_that_vanished_before_replace_changed() {
        let mut fake = Fake::new().counted().copies(&[None]);

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(matches!(result, Err(Error::SelectionChanged)), "{result:?}");
        assert_eq!(fake.clears, 0);
        assert!(fake.pasted.is_empty());
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_counted_changed_selection_is_not_replaced() {
        let mut fake = Fake::new().counted().copies(&[Some("teh cat!")]);

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(matches!(result, Err(Error::SelectionChanged)), "{result:?}");
        assert!(fake.pasted.is_empty());
        assert_eq!(fake.restored, [original()]);
    }
}
