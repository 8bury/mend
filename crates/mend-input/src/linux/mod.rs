mod clipboard;
mod focus;
mod job;
mod modifiers;
mod paste;
mod portal;
mod remote_desktop;
mod session;

use crate::Error;

pub struct Held {
    pub(crate) selection: clipboard::Selection,
    pub(crate) snapshot: Option<clipboard::Snapshot>,
}

pub fn capture() -> Result<(String, Held), Error> {
    job::capture()
}

pub fn replace(original: String, held: Held, text: &str) -> Result<(), Error> {
    job::replace(original, held, text)
}

pub fn cancel(held: Held) -> Result<(), Error> {
    job::cancel(held)
}

pub fn keep(text: &str) -> Result<(), Error> {
    paste::keep(text)
}

pub fn problems() -> Vec<String> {
    paste::problems()
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Failed(error.to_string())
    }
}

impl From<x11rb::errors::ConnectionError> for Error {
    fn from(error: x11rb::errors::ConnectionError) -> Self {
        Error::Failed(format!("could not talk to the X server: {error}"))
    }
}

impl From<x11rb::errors::ReplyError> for Error {
    fn from(error: x11rb::errors::ReplyError) -> Self {
        Error::Failed(format!("the X server refused a request: {error}"))
    }
}
