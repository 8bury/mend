pub fn supported() -> bool {
    false
}

pub fn enabled() -> Result<bool, String> {
    Ok(false)
}

pub fn set(_on: bool) -> Result<(), String> {
    Err("launch at login is not supported on this system".into())
}
