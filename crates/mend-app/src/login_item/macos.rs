use std::path::Path;

use objc2::rc::autoreleasepool;
use objc2_service_management::{SMAppService, SMAppServiceStatus};

pub fn supported() -> bool {
    std::env::current_exe().is_ok_and(|executable| in_app_bundle(&executable))
}

pub fn enabled() -> Result<bool, String> {
    if !supported() {
        return Ok(false);
    }
    autoreleasepool(|_| status())
}

pub fn set(on: bool) -> Result<(), String> {
    if !supported() {
        return Err("launch at login works only from Mend's app bundle".into());
    }
    autoreleasepool(|_| {
        let service = unsafe { SMAppService::mainAppService() };
        let current = status()?;
        if on && !current {
            unsafe { service.registerAndReturnError() }.map_err(|error| {
                format!("macOS refused to add Mend to the login items: {error}")
            })?;
        } else if !on && current {
            unsafe { service.unregisterAndReturnError() }.map_err(|error| {
                format!("macOS refused to remove Mend from the login items: {error}")
            })?;
        }
        Ok(())
    })
}

fn status() -> Result<bool, String> {
    let status = unsafe { SMAppService::mainAppService().status() };
    match status {
        SMAppServiceStatus::Enabled | SMAppServiceStatus::RequiresApproval => Ok(true),
        SMAppServiceStatus::NotRegistered | SMAppServiceStatus::NotFound => Ok(false),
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
}
