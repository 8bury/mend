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
    let mut job = paste::Job::new();
    let (text, snapshot) = capture_job(&mut job, TIMING)?;
    Ok((text, Held { snapshot }))
}

pub fn replace(original: String, held: Held, text: &str) -> Result<(), Error> {
    let mut job = paste::Job::new();
    replace_job(&mut job, &original, text, held.snapshot, TIMING)
}

pub fn cancel(held: Held) -> Result<(), Error> {
    let mut job = paste::Job::new();
    cancel_job(&mut job, held.snapshot)
}

pub fn problems() -> Vec<String> {
    if keys::trusted() {
        Vec::new()
    } else {
        vec![ACCESSIBILITY_MISSING.to_owned()]
    }
}
