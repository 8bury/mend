mod clipboard;
mod keys;
mod paste;

use crate::Error;
use crate::job::{TIMING, cancel_job, capture_job, replace_job};

const ACCESSIBILITY_RENAME: (usize, usize) = (27, 0);
const KEYSTROKE_SPLIT: (usize, usize) = (27, 3);

const ACCESSIBILITY_LIST: &str = "Accessibility";
const RENAMED_LIST: &str = "Device Control and Data Access";
const PROTECTED_LIST: &str = "System & App Protection Override";

const READ_MISSING: &str = "Mend needs permission to read the selected text in other apps";
const KEYSTROKE_MISSING: &str = "Mend cannot press Command C or Command V in other apps";
const RESTART_HINT: &str = "then restart Mend";

const SECURE_READ: &str = "Secure input is on (a password field or Terminal's Secure Keyboard Entry), so Mend cannot read the selection";
const SECURE_WRITE: &str = "Secure input is on (a password field or Terminal's Secure Keyboard Entry), so Mend cannot paste the fix";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grant {
    Read,
    Keystroke,
}

pub struct Held {
    pub(crate) snapshot: Option<clipboard::Snapshot>,
}

pub fn capture() -> Result<(String, Held), Error> {
    require_grants()?;
    refuse_when_secure(keys::secure_input(), SECURE_READ)?;
    let mut job = paste::Job::new();
    let (text, snapshot) = capture_job(&mut job, TIMING)?;
    Ok((text, Held { snapshot }))
}

pub fn replace(original: String, held: Held, text: &str) -> Result<(), Error> {
    require_grants()?;
    refuse_when_secure(keys::secure_input(), SECURE_WRITE)?;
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
    let version = keys::operating_system_version();
    pending_grants(version)
        .into_iter()
        .map(|grant| message(grant, version))
        .collect()
}

fn require_grants() -> Result<(), Error> {
    let version = keys::operating_system_version();
    match pending_grants(version).first() {
        Some(&grant) => Err(Error::Failed(message(grant, version))),
        None => Ok(()),
    }
}

fn pending_grants(version: (usize, usize)) -> Vec<Grant> {
    let split = accessibility_split(version);
    let missing = missing_grants(keys::trusted(), split, keys::posts_events());
    if missing.contains(&Grant::Read) {
        keys::prompt_for_trust();
    }
    if missing.contains(&Grant::Keystroke) {
        keys::prompt_for_post_event(split);
    }
    missing
}

fn refuse_when_secure(enabled: bool, why: &str) -> Result<(), Error> {
    if !enabled {
        return Ok(());
    }
    Err(Error::Failed(why.to_owned()))
}

fn missing_grants(trusted: bool, split: bool, posts_events: bool) -> Vec<Grant> {
    let mut missing = Vec::new();
    if !trusted {
        missing.push(Grant::Read);
    }
    if keystroke_refused(split, posts_events) {
        missing.push(Grant::Keystroke);
    }
    missing
}

fn message(grant: Grant, version: (usize, usize)) -> String {
    let list = settings_list(version);
    let settings = format!("System Settings > Privacy & Security > {list}");
    match grant {
        Grant::Read => format!("{READ_MISSING}: {settings}"),
        Grant::Keystroke => format!("{KEYSTROKE_MISSING}: {settings}, {RESTART_HINT}"),
    }
}

const fn at_least(version: (usize, usize), base: (usize, usize)) -> bool {
    version.0 > base.0 || (version.0 == base.0 && version.1 >= base.1)
}

const fn accessibility_split(version: (usize, usize)) -> bool {
    at_least(version, KEYSTROKE_SPLIT)
}

const fn keystroke_refused(split: bool, allowed: bool) -> bool {
    split && !allowed
}

const fn settings_list(version: (usize, usize)) -> &'static str {
    if at_least(version, KEYSTROKE_SPLIT) {
        PROTECTED_LIST
    } else if at_least(version, ACCESSIBILITY_RENAME) {
        RENAMED_LIST
    } else {
        ACCESSIBILITY_LIST
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEFORE_MACOS_27: (usize, usize) = (15, 0);
    const MACOS_27: (usize, usize) = (27, 2);
    const MACOS_27_3: (usize, usize) = (27, 3);

    #[test]
    fn the_accessibility_list_keeps_its_name_before_macos_27() {
        assert_eq!(settings_list(BEFORE_MACOS_27), "Accessibility");
        assert_eq!(settings_list((26, 6)), "Accessibility");
    }

    #[test]
    fn macos_27_renames_the_accessibility_list() {
        assert_eq!(settings_list((27, 0)), "Device Control and Data Access");
        assert_eq!(settings_list(MACOS_27), "Device Control and Data Access");
    }

    #[test]
    fn macos_27_3_moves_the_grant_to_system_and_app_protection_override() {
        assert_eq!(
            settings_list(MACOS_27_3),
            "System & App Protection Override"
        );
        assert_eq!(settings_list((28, 0)), "System & App Protection Override");
    }

    #[test]
    fn only_macos_27_3_and_later_split_the_grant() {
        assert!(!accessibility_split(BEFORE_MACOS_27));
        assert!(!accessibility_split(MACOS_27));
        assert!(accessibility_split(MACOS_27_3));
        assert!(accessibility_split((28, 0)));
    }

    #[test]
    fn reading_the_selection_needs_the_trusted_check_on_every_version() {
        for version in [BEFORE_MACOS_27, MACOS_27, MACOS_27_3] {
            let split = accessibility_split(version);

            assert_eq!(
                missing_grants(false, split, true),
                vec![Grant::Read],
                "{version:?}"
            );
            assert!(missing_grants(true, split, true).is_empty(), "{version:?}");
        }
    }

    #[test]
    fn posting_keystrokes_is_refused_only_where_the_grant_was_split() {
        assert_eq!(missing_grants(true, true, false), vec![Grant::Keystroke]);
        assert!(
            missing_grants(true, false, false).is_empty(),
            "below 27.3 Accessibility covers posting"
        );
    }

    #[test]
    fn both_grants_are_reported_when_both_are_missing() {
        assert_eq!(
            missing_grants(false, true, false),
            vec![Grant::Read, Grant::Keystroke]
        );
    }

    #[test]
    fn a_keystroke_refusal_names_the_list_of_the_running_version() {
        let message = message(Grant::Keystroke, MACOS_27_3);

        assert!(
            message.contains(
                "System Settings > Privacy & Security > System & App Protection Override"
            ),
            "{message}"
        );
        assert!(message.contains("restart Mend"), "{message}");
    }

    #[test]
    fn a_read_refusal_names_the_list_of_the_running_version() {
        let message = message(Grant::Read, MACOS_27);

        assert!(
            message.contains("Privacy & Security > Device Control and Data Access"),
            "{message}"
        );
        assert!(!message.contains("restart Mend"), "{message}");
    }

    #[test]
    fn a_refusal_never_looks_like_an_empty_selection() {
        for version in [BEFORE_MACOS_27, MACOS_27, MACOS_27_3] {
            let refused = Error::Failed(message(Grant::Read, version));

            assert_ne!(refused.to_string(), Error::NothingSelected.to_string());
            assert!(refused.to_string().starts_with("Mend "), "{refused}");
        }
    }

    #[test]
    fn nothing_is_refused_while_secure_input_is_off() {
        assert!(refuse_when_secure(false, SECURE_READ).is_ok());
        assert!(refuse_when_secure(false, SECURE_WRITE).is_ok());
    }

    #[test]
    fn secure_input_is_named_as_the_reason_instead_of_the_selection() {
        for why in [SECURE_READ, SECURE_WRITE] {
            let refused = refuse_when_secure(true, why).unwrap_err();
            let message = refused.to_string();

            assert!(matches!(refused, Error::Failed(_)), "{refused:?}");
            assert!(message.contains("Secure input is on"), "{message}");
            assert!(
                message.contains("Secure Keyboard Entry"),
                "the terminal setting is named too: {message}"
            );
            assert_ne!(message, Error::NothingSelected.to_string());
        }
    }

    #[test]
    fn reading_and_pasting_under_secure_input_are_told_apart() {
        assert!(SECURE_READ.contains("read the selection"), "{SECURE_READ}");
        assert!(SECURE_WRITE.contains("paste the fix"), "{SECURE_WRITE}");
        assert_ne!(SECURE_READ, SECURE_WRITE);
    }
}
