use std::fmt;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as platform;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod unsupported;
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
use unsupported as platform;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod job;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod terminal;

#[derive(Debug)]
pub enum Error {
    NothingSelected,
    SelectionChanged,
    Unsupported(String),
    Failed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NothingSelected => f.write_str("no text was selected"),
            Error::SelectionChanged => {
                f.write_str("the selected text changed, so nothing was replaced")
            }
            Error::Unsupported(why) => write!(f, "not supported here: {why}"),
            Error::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

pub struct Selection {
    pub text: String,
    held: platform::Held,
}

pub fn capture() -> Result<Selection, Error> {
    let (text, held) = platform::capture()?;
    Ok(Selection { text, held })
}

pub fn replace(selection: Selection, text: &str) -> Result<(), Error> {
    platform::replace(selection.text, selection.held, text)
}

pub fn cancel(selection: Selection) -> Result<(), Error> {
    platform::cancel(selection.held)
}

pub fn problems() -> Vec<String> {
    platform::problems()
}
