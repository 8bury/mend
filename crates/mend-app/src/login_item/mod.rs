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

pub fn supported() -> bool {
    platform::supported()
}

pub fn enabled() -> Result<bool, String> {
    platform::enabled()
}

pub fn set(on: bool) -> Result<(), String> {
    platform::set(on)
}

#[cfg(target_os = "linux")]
pub fn tidy() -> Result<(), String> {
    linux::tidy()
}
