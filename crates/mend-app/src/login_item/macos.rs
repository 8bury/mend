use std::path::Path;

use objc2::rc::autoreleasepool;
use objc2_service_management::{SMAppService, SMAppServiceStatus};

use super::Login;

const NEWER: &str = "Launch at login needs macOS 13 or later.";
const BUNDLE: &str = "Launch at login works only from Mend's app bundle";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LoginStatus {
    Enabled,
    NeedsApproval,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Register,
    Unregister,
    Nothing,
}

fn change(on: bool, status: LoginStatus) -> Change {
    match (on, status) {
        (true, LoginStatus::Off) => Change::Register,
        (false, LoginStatus::Enabled | LoginStatus::NeedsApproval) => Change::Unregister,
        _ => Change::Nothing,
    }
}

fn report(status: LoginStatus) -> Login {
    match status {
        LoginStatus::Enabled => Login {
            on: true,
            note: None,
        },
        LoginStatus::NeedsApproval => super::pending_login(),
        LoginStatus::Off => Login {
            on: false,
            note: None,
        },
    }
}

pub fn supported() -> bool {
    std::env::current_exe().is_ok_and(|executable| in_app_bundle(&executable))
}

pub fn login() -> Result<Login, String> {
    if !objc2::available!(macos = 13.0) {
        return Ok(Login {
            on: false,
            note: Some(NEWER.to_string()),
        });
    }
    if !supported() {
        return Ok(Login {
            on: false,
            note: Some(BUNDLE.to_string()),
        });
    }
    autoreleasepool(|_| Ok(report(approval()?)))
}

pub fn set(on: bool) -> Result<(), String> {
    if !supported() {
        return Err(BUNDLE.into());
    }
    if !objc2::available!(macos = 13.0) {
        return Err(NEWER.into());
    }
    autoreleasepool(|_| {
        let service = unsafe { SMAppService::mainAppService() };
        match change(on, approval()?) {
            Change::Register => {
                unsafe { service.registerAndReturnError() }.map_err(|error| {
                    format!("macOS refused to add Mend to the login items: {error}")
                })?;
            }
            Change::Unregister => {
                unsafe { service.unregisterAndReturnError() }.map_err(|error| {
                    format!("macOS refused to remove Mend from the login items: {error}")
                })?;
            }
            Change::Nothing => {}
        }
        Ok(())
    })
}

fn approval() -> Result<LoginStatus, String> {
    let status = unsafe { SMAppService::mainAppService().status() };
    match status {
        SMAppServiceStatus::Enabled => Ok(LoginStatus::Enabled),
        SMAppServiceStatus::RequiresApproval => Ok(LoginStatus::NeedsApproval),
        SMAppServiceStatus::NotRegistered | SMAppServiceStatus::NotFound => Ok(LoginStatus::Off),
        _ => Err("macOS returned an unknown login item status".into()),
    }
}

fn in_app_bundle(executable: &Path) -> bool {
    executable
        .components()
        .any(|component| component.as_os_str().to_string_lossy().ends_with(".app"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_bundle_counts() {
        assert!(in_app_bundle(Path::new(
            "/Applications/Mend.app/Contents/MacOS/mend-app"
        )));
        assert!(!in_app_bundle(Path::new(
            "/Users/me/mend/target/debug/mend-app"
        )));
        assert!(!in_app_bundle(Path::new("/tmp/application/mend-app")));
    }

    #[test]
    fn waiting_for_approval_keeps_the_switch_on() {
        let waiting = report(LoginStatus::NeedsApproval);
        assert!(waiting.on);
        assert!(waiting.note.is_some(), "the row says what to approve");
        assert!(!report(LoginStatus::Off).on);
        assert!(report(LoginStatus::Off).note.is_none());
        assert!(report(LoginStatus::Enabled).on);
    }

    #[test]
    fn turning_on_an_unregistered_login_item_registers_it() {
        assert_eq!(change(true, LoginStatus::Off), Change::Register);
        assert_eq!(change(false, LoginStatus::Off), Change::Nothing);
    }

    #[test]
    fn an_item_that_already_waits_for_approval_is_not_registered_again() {
        assert_eq!(
            change(true, LoginStatus::NeedsApproval),
            Change::Nothing,
            "macOS holds the registration and only needs the approval"
        );
        assert_eq!(
            change(false, LoginStatus::NeedsApproval),
            Change::Unregister,
            "turning it off drops the registration macOS kept"
        );
    }

    #[test]
    fn an_enabled_item_is_left_alone_when_it_is_turned_on_again() {
        assert_eq!(change(true, LoginStatus::Enabled), Change::Nothing);
        assert_eq!(change(false, LoginStatus::Enabled), Change::Unregister);
    }
}
