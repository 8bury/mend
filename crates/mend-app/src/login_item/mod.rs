#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod other;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
use other as platform;
#[cfg(target_os = "windows")]
use windows as platform;

#[cfg(any(target_os = "macos", test))]
use std::path::Path;

#[cfg(any(target_os = "macos", test))]
const APPROVAL: &str = "Approve Mend in System Settings > General > Login Items.";
#[cfg(any(target_os = "macos", test))]
const MOVE: &str = "Move Mend to Applications to start at login.";
#[cfg(any(target_os = "macos", test))]
const BUNDLE: &str = "Launch at login works only from Mend's app bundle.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Login {
    pub on: bool,
    pub note: Option<String>,
}

#[cfg(any(target_os = "macos", test))]
fn pending_login() -> Login {
    Login {
        on: true,
        note: Some(APPROVAL.to_string()),
    }
}

#[cfg(any(target_os = "macos", test))]
fn bundle_refusal(executable: &Path) -> Option<&'static str> {
    let path = executable.to_string_lossy();
    if path.starts_with("/Volumes/") || path.contains("/AppTranslocation/") {
        return Some(MOVE);
    }
    let bundled = executable
        .components()
        .any(|part| part.as_os_str().to_string_lossy().ends_with(".app"));
    (!bundled).then_some(BUNDLE)
}

pub fn supported() -> bool {
    platform::supported()
}

#[cfg(target_os = "macos")]
pub fn login() -> Result<Login, String> {
    macos::login()
}

#[cfg(not(target_os = "macos"))]
pub fn login() -> Result<Login, String> {
    platform::enabled().map(|on| Login { on, note: None })
}

pub fn set(on: bool) -> Result<(), String> {
    platform::set(on)
}

#[cfg(target_os = "linux")]
pub fn tidy() -> Result<(), String> {
    linux::tidy()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_waiting_for_approval_reads_as_on_with_a_note() {
        let login = pending_login();
        assert!(
            login.on,
            "macOS holds the registration, so the switch stays on"
        );
        let note = login.note.expect("the row says what to approve");
        assert!(note.contains("Login Items"), "{note}");
    }

    #[test]
    fn a_copy_on_a_disk_image_cannot_start_at_login() {
        assert_eq!(
            bundle_refusal(Path::new("/Volumes/Mend/Mend.app/Contents/MacOS/mend-app")),
            Some(MOVE)
        );
    }

    #[test]
    fn a_translocated_copy_cannot_start_at_login() {
        assert_eq!(
            bundle_refusal(Path::new(
                "/private/var/folders/1x/2y/T/AppTranslocation/9C1B-4A2E/d/Mend.app/Contents/MacOS/mend-app"
            )),
            Some(MOVE)
        );
    }

    #[test]
    fn a_bundle_in_applications_can_start_at_login() {
        assert_eq!(
            bundle_refusal(Path::new("/Applications/Mend.app/Contents/MacOS/mend-app")),
            None
        );
        assert_eq!(
            bundle_refusal(Path::new(
                "/Users/me/Applications/Mend.app/Contents/MacOS/mend-app"
            )),
            None
        );
    }

    #[test]
    fn a_build_outside_a_bundle_cannot_start_at_login() {
        assert_eq!(
            bundle_refusal(Path::new("/Users/me/mend/target/debug/mend-app")),
            Some(BUNDLE)
        );
        assert_eq!(
            bundle_refusal(Path::new("/tmp/application/mend-app")),
            Some(BUNDLE)
        );
    }
}
