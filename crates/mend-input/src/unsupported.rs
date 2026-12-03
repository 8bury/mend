use crate::Error;

pub struct Held;

pub fn capture() -> Result<(String, Held), Error> {
    Err(Error::Unsupported(
        "selection capture is not implemented on this platform yet".into(),
    ))
}

pub fn replace(_original: String, _held: Held, _text: &str) -> Result<(), Error> {
    Err(Error::Unsupported(
        "pasting is not implemented on this platform yet".into(),
    ))
}

pub fn cancel(_held: Held) -> Result<(), Error> {
    Ok(())
}

pub fn keep(_text: &str) -> Result<(), Error> {
    Err(Error::Unsupported(
        "writing the clipboard is not implemented on this platform yet".into(),
    ))
}

pub fn problems() -> Vec<String> {
    Vec::new()
}
