use std::cell::RefCell;
use std::thread;
use std::time::{Duration, Instant};

use crate::Error;
use crate::terminal;

const SELECT_SETTLE: Duration = Duration::from_millis(120);
const COPY_SETTLE: Duration = Duration::from_millis(40);
const COPY_DEADLINE: Duration = Duration::from_millis(600);
const COPY_POLL: Duration = Duration::from_millis(40);
const CLEAR_GRACE: Duration = Duration::from_millis(120);

pub(crate) const MODIFIER_WAIT_LIMIT: Duration = Duration::from_secs(2);
pub(crate) const CLIPBOARD_RESTORE_DELAY: Duration = Duration::from_millis(800);

thread_local! {
    static CAPTURED: RefCell<Option<String>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    pub(crate) select_settle: Duration,
    pub(crate) copy_settle: Duration,
    pub(crate) copy_deadline: Duration,
    pub(crate) copy_poll: Duration,
    pub(crate) clear_grace: Duration,
}

pub(crate) const TIMING: Timing = Timing {
    select_settle: SELECT_SETTLE,
    copy_settle: COPY_SETTLE,
    copy_deadline: COPY_DEADLINE,
    copy_poll: COPY_POLL,
    clear_grace: CLEAR_GRACE,
};

pub(crate) trait ClipboardJob {
    type Snapshot: Clone;

    fn begin(&mut self) -> Result<Option<Self::Snapshot>, Error>;
    fn clear(&mut self) -> Result<(), Error>;
    fn can_clear(&mut self) -> bool {
        true
    }
    fn select_all(&mut self) -> Result<bool, Error>;
    fn copy_selection(&mut self) -> Result<(), Error>;
    fn clipboard_text(&mut self) -> Result<Option<String>, Error>;
    fn generation(&mut self) -> Result<Option<u64>, Error>;
    fn paste(&mut self, text: &str, original: Option<Self::Snapshot>) -> Result<(), Error>;
    fn restore(&mut self, snapshot: Self::Snapshot) -> Result<(), Error>;
}

pub(crate) fn begin_session() {
    terminal::forget();
    forget();
}

pub(crate) fn capture_job<J: ClipboardJob>(
    job: &mut J,
    timing: Timing,
) -> Result<(String, Option<J::Snapshot>), Error> {
    let snapshot = job.begin()?;
    let before = job.clipboard_text().ok().flatten();
    let before = before.as_deref().filter(|text| !text.trim().is_empty());
    match capture_selection(job, timing, before) {
        Ok(text) => {
            remember(&text);
            Ok((text, snapshot))
        }
        Err(error) => {
            forget();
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
    forget();
    if let Some(snapshot) = snapshot.take() {
        put_back(job, snapshot);
    }
    result
}

pub(crate) fn cancel_job<J: ClipboardJob>(
    job: &mut J,
    snapshot: Option<J::Snapshot>,
) -> Result<(), Error> {
    let Some(snapshot) = snapshot else {
        forget();
        return Ok(());
    };
    let ours = match taken() {
        Some(captured) => match job.clipboard_text() {
            Ok(Some(current)) => current == captured,
            _ => true,
        },
        None => true,
    };
    if ours { job.restore(snapshot) } else { Ok(()) }
}

fn remember(text: &str) {
    CAPTURED.with(|captured| {
        *captured.borrow_mut() = Some(text.to_owned());
    });
}

fn forget() {
    CAPTURED.with(|captured| {
        *captured.borrow_mut() = None;
    });
}

fn taken() -> Option<String> {
    CAPTURED.with(|captured| captured.borrow_mut().take())
}

fn capture_selection<J: ClipboardJob>(
    job: &mut J,
    timing: Timing,
    before: Option<&str>,
) -> Result<String, Error> {
    let Some(generation) = job.generation()? else {
        return capture_by_clearing(job, timing, before);
    };
    job.copy_selection()?;
    if let Some(text) = copied_since(job, timing, generation)? {
        return accept(job, timing, before, text);
    }
    if !job.select_all()? {
        return Err(Error::NothingSelected);
    }
    thread::sleep(timing.select_settle);
    let generation = job.generation()?.unwrap_or(generation);
    job.copy_selection()?;
    match copied_since(job, timing, generation)? {
        Some(text) => accept(job, timing, before, text),
        None => Err(Error::NothingSelected),
    }
}

fn accept<J: ClipboardJob>(
    job: &mut J,
    timing: Timing,
    before: Option<&str>,
    text: String,
) -> Result<String, Error> {
    if before != Some(text.as_str()) {
        return Ok(text);
    }
    capture_by_clearing(job, timing, before)
}

fn capture_by_clearing<J: ClipboardJob>(
    job: &mut J,
    timing: Timing,
    before: Option<&str>,
) -> Result<String, Error> {
    if !job.can_clear() {
        return capture_without_clearing(job, timing, before);
    }
    if let Some(text) = cleared_copy(job, timing)? {
        return Ok(text);
    }
    if !job.select_all()? {
        return Err(Error::NothingSelected);
    }
    thread::sleep(timing.select_settle);
    cleared_copy(job, timing)?.ok_or(Error::NothingSelected)
}

fn capture_without_clearing<J: ClipboardJob>(
    job: &mut J,
    timing: Timing,
    before: Option<&str>,
) -> Result<String, Error> {
    if let Some(text) = copied_besides(job, timing, before)? {
        return Ok(text);
    }
    if !job.select_all()? {
        return Err(Error::NothingSelected);
    }
    thread::sleep(timing.select_settle);
    copied_besides(job, timing, before)?.ok_or(Error::NothingSelected)
}

fn copied_besides<J: ClipboardJob>(
    job: &mut J,
    timing: Timing,
    before: Option<&str>,
) -> Result<Option<String>, Error> {
    job.copy_selection()?;
    Ok(copied_text(job, timing)?.filter(|text| before != Some(text.as_str())))
}

fn cleared_copy<J: ClipboardJob>(job: &mut J, timing: Timing) -> Result<Option<String>, Error> {
    clear(job, "before copying the selection")?;
    if refilled(job, timing)? {
        return Err(Error::NothingSelected);
    }
    job.copy_selection()?;
    copied_text(job, timing)
}

fn refilled<J: ClipboardJob>(job: &mut J, timing: Timing) -> Result<bool, Error> {
    thread::sleep(timing.clear_grace);
    Ok(job
        .clipboard_text()?
        .is_some_and(|text| !text.trim().is_empty()))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn refresh_snapshot<J: ClipboardJob>(
    job: &mut J,
    original: &str,
    snapshot: &mut Option<J::Snapshot>,
) {
    let changed = match job.clipboard_text() {
        Ok(None) => true,
        Ok(Some(current)) => current != original,
        Err(_) => false,
    };
    if !changed {
        return;
    }
    if let Ok(Some(fresh)) = job.begin() {
        *snapshot = Some(fresh);
    }
}

fn replace_selection<J: ClipboardJob>(
    job: &mut J,
    original: &str,
    text: &str,
    snapshot: &mut Option<J::Snapshot>,
    timing: Timing,
) -> Result<(), Error> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    refresh_snapshot(job, original, snapshot);
    let recopied = match job.generation()? {
        Some(generation) => {
            job.copy_selection()?;
            copied_since(job, timing, generation)?
        }
        None => {
            if !job.can_clear() {
                return Err(Error::Failed(
                    "the clipboard could not be read, so Mend could not check the selection".into(),
                ));
            }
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
    if job
        .clipboard_text()?
        .is_some_and(|text| !text.trim().is_empty())
    {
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

pub(crate) fn put_back_after_paste(
    holds: Result<bool, Error>,
    restore: impl FnOnce() -> Result<(), Error>,
) -> Option<Error> {
    match holds {
        Ok(false) => None,
        Ok(true) | Err(_) => restore().err(),
    }
}

pub(crate) fn warn(problem: Error) {
    eprintln!("mend: the text was replaced, but {problem}");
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
            clear_grace: Duration::ZERO,
        }
    }

    fn original() -> String {
        ORIGINAL_TEXT.to_owned()
    }

    #[derive(Debug)]
    struct Fake {
        snapshot: Option<String>,
        clipboard: Option<String>,
        can_clear: bool,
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
        read_fails: bool,
        refill_after_clear: Option<String>,
        reads_since_clear: usize,
        fresh: VecDeque<Option<String>>,
        begins: usize,
        reads: usize,
        events: Vec<&'static str>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                snapshot: Some(original()),
                clipboard: Some(ORIGINAL_TEXT.to_owned()),
                can_clear: true,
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
                read_fails: false,
                refill_after_clear: None,
                reads_since_clear: 0,
                fresh: VecDeque::new(),
                begins: 0,
                reads: 0,
                events: Vec::new(),
            }
        }

        fn copies(mut self, copies: &[Option<&str>]) -> Self {
            self.copies = copies.iter().map(|copy| copy.map(str::to_owned)).collect();
            self
        }

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        fn freshened(mut self, snapshots: &[Option<&str>]) -> Self {
            self.fresh = snapshots
                .iter()
                .map(|snapshot| snapshot.map(str::to_owned))
                .collect();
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

        fn refilling_after_clear(mut self, text: &str) -> Self {
            self.refill_after_clear = Some(text.to_owned());
            self
        }
    }

    impl ClipboardJob for Fake {
        type Snapshot = String;

        fn begin(&mut self) -> Result<Option<Self::Snapshot>, Error> {
            self.begins += 1;
            self.events.push("snapshot");
            if self.begins > 1
                && let Some(fresh) = self.fresh.pop_front()
            {
                return Ok(fresh);
            }
            Ok(self.snapshot.clone())
        }

        fn can_clear(&mut self) -> bool {
            self.can_clear
        }

        fn clear(&mut self) -> Result<(), Error> {
            self.clears += 1;
            if self.clear_fails {
                return Err(Error::Failed("the test clear failed".into()));
            }
            self.reads_since_clear = 0;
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
            self.events.push("copy");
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
            self.reads += 1;
            self.events.push("read");
            if self.read_fails {
                return Err(Error::Failed("the test clipboard cannot be read".into()));
            }
            if self.refill_after_clear.is_some() {
                self.reads_since_clear += 1;
                if self.reads_since_clear > 1 {
                    return Ok(self.refill_after_clear.take());
                }
            }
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
    fn a_clear_that_leaves_only_whitespace_counts_as_cleared() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        fake.clear_leaves_text = true;
        fake.clipboard = Some("  \n ".to_owned());

        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "teh cat");
        assert_eq!(snapshot, Some(original()));
        assert_eq!(fake.copy_calls, 1);
        assert_eq!(fake.clears, 1);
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

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_clipboard_the_user_replaced_during_the_review_comes_back_as_it_is_now() {
        let mut fake = Fake::new()
            .copies(&[Some("teh cat"), Some("teh cat")])
            .freshened(&[Some("copied while the review was open")]);
        capture_job(&mut fake, timing()).unwrap();
        fake.clipboard = Some("copied while the review was open".to_owned());

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(fake.pasted, ["the cat"]);
        assert_eq!(
            fake.pasted_original,
            Some("copied while the review was open".to_owned()),
            "the paste restores what the clipboard holds now, not what it held before the review"
        );
        assert!(fake.fresh.is_empty(), "the stale snapshot is replaced once");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_newer_clipboard_is_saved_before_the_verification_copy_replaces_it() {
        let mut fake = Fake::new()
            .copies(&[Some("teh cat"), Some("teh cat")])
            .freshened(&[Some("copied while the review was open")]);
        capture_job(&mut fake, timing()).unwrap();
        fake.clipboard = Some("copied while the review was open".to_owned());
        fake.events.clear();

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(result.is_ok(), "{result:?}");
        let saved = fake
            .events
            .iter()
            .position(|event| *event == "snapshot")
            .expect("the clipboard is saved again");
        let recopied = fake
            .events
            .iter()
            .position(|event| *event == "copy")
            .expect("the selection is copied again");
        assert!(
            saved < recopied,
            "the copy the user made during the review is saved before the verification chord: {:?}",
            fake.events
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_replacement_that_lost_the_selection_puts_the_newer_clipboard_back() {
        let mut fake = Fake::new()
            .copies(&[Some("teh cat"), Some("teh cat!")])
            .freshened(&[Some("copied while the review was open")]);
        capture_job(&mut fake, timing()).unwrap();
        fake.clipboard = Some("copied while the review was open".to_owned());

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(matches!(result, Err(Error::SelectionChanged)), "{result:?}");
        assert!(fake.pasted.is_empty());
        assert_eq!(
            fake.restored,
            ["copied while the review was open".to_owned()],
            "the copy made during the review must not be thrown away"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_unchanged_clipboard_keeps_the_snapshot_taken_at_capture() {
        let mut fake = Fake::new()
            .copies(&[Some("teh cat"), Some("teh cat")])
            .freshened(&[Some("unexpected")]);
        capture_job(&mut fake, timing()).unwrap();

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(fake.pasted_original, Some(original()));
        assert_eq!(fake.fresh.len(), 1, "the capture snapshot is still the one");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_clipboard_that_cannot_be_read_at_paste_time_keeps_the_capture_snapshot() {
        let mut fake = Fake::new()
            .copies(&[Some("teh cat"), Some("teh cat")])
            .freshened(&[None]);
        capture_job(&mut fake, timing()).unwrap();
        fake.clipboard = None;

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(
            fake.pasted_original,
            Some(original()),
            "an unreadable clipboard must not throw the saved one away"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_empty_clipboard_at_paste_time_is_snapshotted_afresh() {
        let mut fake = Fake::new()
            .copies(&[Some("teh cat"), Some("teh cat")])
            .freshened(&[Some("")]);
        capture_job(&mut fake, timing()).unwrap();
        fake.clipboard = Some(String::new());

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(fake.pasted_original, Some(String::new()));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_review_that_could_not_snapshot_still_puts_the_users_new_copy_back() {
        let mut fake = Fake::new()
            .copies(&[Some("teh cat"), Some("teh cat")])
            .freshened(&[Some("copied while the review was open")]);
        fake.snapshot = None;
        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();
        assert_eq!(text, "teh cat");
        assert_eq!(snapshot, None, "the capture could not save the clipboard");
        fake.clipboard = Some("copied while the review was open".to_owned());

        let result = replace_job(&mut fake, "teh cat", "the cat", snapshot, timing());

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(fake.pasted, ["the cat"]);
        assert_eq!(
            fake.pasted_original,
            Some("copied while the review was open".to_owned()),
            "a copy made during the review is saved and comes back after the paste"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_review_that_could_not_snapshot_leaves_an_unchanged_clipboard_to_the_paste() {
        let mut fake = Fake::new()
            .copies(&[Some("teh cat"), Some("teh cat")])
            .freshened(&[Some("the selected text")]);
        fake.snapshot = None;
        let (_, snapshot) = capture_job(&mut fake, timing()).unwrap();

        let result = replace_job(&mut fake, "teh cat", "the cat", snapshot, timing());

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(
            fake.pasted_original, None,
            "the clipboard still holds Mend's own copy of the selection, which must not come back"
        );
        assert_eq!(fake.fresh.len(), 1, "no snapshot is taken over it");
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
        fake.clipboard = Some("teh cat".to_owned());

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
        forget();

        cancel_job(&mut fake, Some(original())).unwrap();

        assert_eq!(fake.restored, [original()]);
        assert!(fake.pasted.is_empty());
        assert_eq!(fake.clears, 0);
    }

    #[test]
    fn cancel_restores_the_clipboard_it_still_owns() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        capture_job(&mut fake, timing()).unwrap();

        cancel_job(&mut fake, Some(original())).unwrap();

        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn cancel_leaves_a_clipboard_the_user_copied_to() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        capture_job(&mut fake, timing()).unwrap();
        fake.clipboard = Some("copied while the review was open".to_owned());

        cancel_job(&mut fake, Some(original())).unwrap();

        assert!(
            fake.restored.is_empty(),
            "the clipboard belongs to the user now"
        );
    }

    #[test]
    fn cancel_restores_when_the_clipboard_cannot_be_read() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        capture_job(&mut fake, timing()).unwrap();
        fake.read_fails = true;

        cancel_job(&mut fake, Some(original())).unwrap();

        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_cancel_with_nothing_to_restore_never_reads_the_clipboard() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        capture_job(&mut fake, timing()).unwrap();
        let reads = fake.reads;

        cancel_job(&mut fake, None).unwrap();

        assert_eq!(
            fake.reads, reads,
            "a cancel with nothing saved probes no clipboard, which on GNOME can take the focus"
        );
        assert!(fake.restored.is_empty());
    }

    #[test]
    fn a_selection_that_matches_the_previous_clipboard_is_still_captured() {
        let mut fake = Fake::new()
            .counted()
            .copies(&[Some("ola mundo"), Some("ola mundo")]);
        fake.clipboard = Some("ola mundo".to_owned());

        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "ola mundo");
        assert_eq!(snapshot, Some(original()));
        assert_eq!(
            fake.clears, 1,
            "the copy is confirmed from an emptied clipboard"
        );
        assert_eq!(fake.selects, 0);
        assert!(fake.restored.is_empty(), "capture keeps the clipboard");
    }

    #[test]
    fn a_clipboard_that_the_manager_refills_after_the_clear_selects_nothing() {
        let mut fake = Fake::new()
            .counted()
            .refilling_after_clear("ola mundo")
            .copies(&[Some("ola mundo")]);
        fake.clipboard = Some("ola mundo".to_owned());

        let error = capture_job(&mut fake, timing()).unwrap_err();

        assert!(matches!(error, Error::NothingSelected), "{error:?}");
        assert!(fake.pasted.is_empty());
        assert_eq!(fake.restored, [original()]);
    }

    #[test]
    fn a_clipboard_emptied_before_the_copy_accepts_text_that_matches_the_old_one() {
        let mut fake = Fake::new().copies(&[Some("ola mundo")]);
        fake.clipboard = Some("ola mundo".to_owned());

        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "ola mundo");
        assert_eq!(snapshot, Some(original()));
        assert_eq!(fake.clears, 1);
    }

    #[test]
    fn a_clipboard_manager_that_refills_the_empty_clipboard_selects_nothing() {
        let mut fake = Fake::new().refilling_after_clear("ola mundo");
        fake.clipboard = Some("ola mundo".to_owned());

        let error = capture_job(&mut fake, timing()).unwrap_err();

        assert!(matches!(error, Error::NothingSelected), "{error:?}");
        assert_eq!(
            fake.copy_calls, 0,
            "no chord is sent while the clipboard is not empty"
        );
        assert_eq!(fake.restored, [original()]);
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
    fn the_settle_after_select_all_gives_a_big_document_time_to_select() {
        assert!(TIMING.select_settle >= Duration::from_millis(120));
    }

    #[test]
    fn the_clipboard_restore_waits_for_a_slow_paste() {
        assert!(CLIPBOARD_RESTORE_DELAY >= Duration::from_millis(800));
    }

    #[test]
    fn the_clear_grace_lets_a_clipboard_manager_put_its_text_back() {
        assert!(CLEAR_GRACE >= Duration::from_millis(100));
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

    #[test]
    fn a_restore_problem_after_a_successful_paste_is_reported_not_failed() {
        assert!(put_back_after_paste(Ok(true), || Ok(())).is_none());

        let problem = put_back_after_paste(Ok(true), || {
            Err(Error::Failed(
                "the clipboard was only partly restored: image/png did not".into(),
            ))
        });

        assert!(
            problem.is_some_and(|problem| problem.to_string().contains("partly restored")),
            "the replacement stands and the restore problem is only a warning"
        );
    }

    #[test]
    fn a_clipboard_that_is_no_longer_ours_is_left_alone() {
        assert!(put_back_after_paste(Ok(false), || unreachable!()).is_none());
    }

    #[test]
    fn a_clipboard_that_cannot_be_read_after_a_paste_is_still_restored() {
        let mut restored = false;
        let problem = put_back_after_paste(
            Err(Error::Failed("the clipboard could not be read".into())),
            || {
                restored = true;
                Ok(())
            },
        );

        assert!(problem.is_none());
        assert!(
            restored,
            "a clipboard Mend cannot read is treated as its own, like cancel does"
        );
    }

    #[test]
    fn a_whitespace_only_refill_is_not_a_refill() {
        let mut fake = Fake::new();
        fake.clipboard = Some(" \n ".to_owned());

        assert!(!refilled(&mut fake, timing()).unwrap());
    }

    #[test]
    fn a_capture_that_cannot_clear_the_clipboard_still_copies_the_selection() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        fake.can_clear = false;
        fake.snapshot = None;
        fake.clipboard = Some(original());

        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "teh cat");
        assert_eq!(snapshot, None, "nothing to put back after the paste");
        assert_eq!(fake.clears, 0, "the clipboard is left alone");
        assert_eq!(fake.copy_calls, 1);
        assert_eq!(fake.selects, 0);
    }

    #[test]
    fn a_capture_that_cannot_clear_skips_a_copy_that_changes_nothing() {
        let mut fake = Fake::new().copies(&[Some(ORIGINAL_TEXT)]);
        fake.can_clear = false;
        fake.snapshot = None;

        let error = capture_job(&mut fake, timing()).unwrap_err();

        assert!(matches!(error, Error::NothingSelected), "{error:?}");
        assert_eq!(fake.clears, 0);
        assert_eq!(fake.selects, 1, "it selects all once before giving up");
    }

    #[test]
    fn a_capture_after_a_failed_snapshot_clears_the_clipboard_again() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        fake.can_clear = false;
        fake.snapshot = None;
        fake.clipboard = Some(original());
        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();
        assert_eq!(text, "teh cat");
        assert_eq!(snapshot, None);
        assert_eq!(fake.clears, 0);

        fake.can_clear = true;
        fake.snapshot = Some(original());
        fake.clipboard = Some(original());
        fake.copies = VecDeque::from([Some("teh cat".to_owned())]);
        let (text, snapshot) = capture_job(&mut fake, timing()).unwrap();

        assert_eq!(text, "teh cat");
        assert_eq!(snapshot, Some(original()));
        assert_eq!(fake.clears, 1, "the next capture clears the clipboard");
    }

    #[test]
    fn replace_does_not_clear_a_clipboard_it_could_not_read() {
        let mut fake = Fake::new().copies(&[Some("teh cat")]);
        fake.can_clear = false;

        let result = replace_job(&mut fake, "teh cat", "the cat", Some(original()), timing());

        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.to_string().contains("could not be read")),
            "{result:?}"
        );
        assert_eq!(fake.clears, 0);
        assert!(fake.pasted.is_empty(), "nothing is pasted over a guess");
        assert_eq!(fake.restored, [original()]);
    }
}
