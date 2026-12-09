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
const APPROVAL: &str = "Approve Mend in System Settings > General > Login Items.";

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
}
