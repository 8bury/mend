mod clipboard;
mod keys;
mod paste;

use crate::Error;
use crate::job::{TIMING, cancel_job, capture_job, replace_job};

const ACCESSIBILITY_MISSING: &str = "Mend needs Accessibility permission to read and replace text: System Settings > Privacy & Security > Accessibility";

pub struct Held {
    pub(crate) snapshot: Option<clipboard::Snapshot>,
}

pub fn capture() -> Result<(String, Held), Error> {
    require_accessibility()?;
    let mut job = paste::Job::new();
    let (text, snapshot) = capture_job(&mut job, TIMING)?;
    Ok((text, Held { snapshot }))
}

pub fn replace(original: String, held: Held, text: &str) -> Result<(), Error> {
    require_accessibility()?;
    let mut job = paste::Job::new();
    replace_job(&mut job, &original, text, held.snapshot, TIMING)
}

pub fn cancel(held: Held) -> Result<(), Error> {
    let mut job = paste::Job::new();
    cancel_job(&mut job, held.snapshot)
}

pub fn keep(text: &str) -> Result<(), Error> {
    clipboard::write_text(text, false).map(drop)
}

pub fn problems() -> Vec<String> {
    if keys::trusted() {
        return Vec::new();
    }
    keys::prompt_for_trust();
    vec![ACCESSIBILITY_MISSING.to_owned()]
}

fn require_accessibility() -> Result<(), Error> {
    let trusted = keys::trusted();
    if !trusted {
        keys::prompt_for_trust();
    }
    access(trusted)
}

fn access(trusted: bool) -> Result<(), Error> {
    if trusted {
        return Ok(());
    }
    Err(Error::Failed(ACCESSIBILITY_MISSING.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trusted_process_is_allowed_to_capture_and_replace() {
        assert!(access(true).is_ok());
    }

    #[test]
    fn an_untrusted_process_is_told_about_accessibility_not_about_the_selection() {
        let error = access(false).unwrap_err();
        let message = error.to_string();

        assert!(matches!(error, Error::Failed(_)), "{error:?}");
        assert!(message.contains("Accessibility permission"), "{message}");
        assert!(
            message.contains("Privacy & Security > Accessibility"),
            "{message}"
        );
        assert_ne!(message, Error::NothingSelected.to_string());
    }
}
