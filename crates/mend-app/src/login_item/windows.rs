use std::ptr;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "Mend";

pub fn supported() -> bool {
    true
}

pub fn enabled() -> Result<bool, String> {
    let Some(key) = open(RUN_KEY, KEY_READ)? else {
        return Ok(false);
    };
    let found = command(key);
    unsafe { RegCloseKey(key) };
    Ok(found?.is_some())
}

pub fn set(on: bool) -> Result<(), String> {
    if on {
        let executable = std::env::current_exe()
            .map_err(|error| format!("could not locate the Mend executable: {error}"))?;
        write_startup_command(&startup_command(&executable))
    } else {
        remove_startup_command()
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open(subkey: &str, access: u32) -> Result<Option<HKEY>, String> {
    let subkey = wide(subkey);
    let mut key: HKEY = ptr::null_mut();
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, access, &mut key) };
    match status {
        ERROR_SUCCESS => Ok(Some(key)),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        other => Err(format!(
            "could not open the Windows startup applications: error {other}"
        )),
    }
}

fn command(key: HKEY) -> Result<Option<String>, String> {
    let name = wide(VALUE_NAME);
    let mut kind: REG_VALUE_TYPE = 0;
    let mut size = 0u32;
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            ptr::null(),
            &mut kind,
            ptr::null_mut(),
            &mut size,
        )
    };
    match status {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(None),
        other => {
            return Err(format!(
                "could not read the Mend startup registration: error {other}"
            ));
        }
    }
    let mut buffer = vec![0u8; size as usize];
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            ptr::null(),
            &mut kind,
            buffer.as_mut_ptr(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!(
            "could not read the Mend startup registration: error {status}"
        ));
    }
    buffer.truncate(size as usize);
    Ok(Some(decode(&buffer)))
}

fn decode(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    let end = units
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn write_startup_command(value: &str) -> Result<(), String> {
    let subkey = wide(RUN_KEY);
    let mut key: HKEY = ptr::null_mut();
    let mut disposition = 0u32;
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            ptr::null(),
            0,
            KEY_WRITE,
            ptr::null(),
            &mut key,
            &mut disposition,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(format!(
            "could not open the Windows startup applications: error {status}"
        ));
    }
    let name = wide(VALUE_NAME);
    let value = wide(value);
    let bytes = value.len() * 2;
    let status = unsafe {
        RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_SZ,
            value.as_ptr().cast::<u8>(),
            bytes as u32,
        )
    };
    unsafe { RegCloseKey(key) };
    if status != ERROR_SUCCESS {
        return Err(format!(
            "could not register Mend to launch at login: error {status}"
        ));
    }
    Ok(())
}

fn remove_startup_command() -> Result<(), String> {
    let Some(key) = open(RUN_KEY, KEY_WRITE)? else {
        return Ok(());
    };
    let name = wide(VALUE_NAME);
    let status = unsafe { RegDeleteValueW(key, name.as_ptr()) };
    unsafe { RegCloseKey(key) };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        other => Err(format!(
            "could not unregister Mend from Windows startup: error {other}"
        )),
    }
}

fn startup_command(executable: &std::path::Path) -> String {
    format!("\"{}\"", executable.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_startup_command_quotes_the_path() {
        assert_eq!(
            startup_command(std::path::Path::new(r"C:\Program Files\Mend\mend-app.exe")),
            r#""C:\Program Files\Mend\mend-app.exe""#
        );
    }

    #[test]
    fn the_registered_command_reads_back() {
        let value = startup_command(std::path::Path::new(r"C:\Mend\mend-app.exe"));
        assert_eq!(
            decode(
                &wide(&value)
                    .iter()
                    .flat_map(|unit| unit.to_le_bytes())
                    .collect::<Vec<u8>>()
            ),
            value
        );
        assert_eq!(decode(&[]), "");
    }

    #[test]
    fn the_value_name_and_key_are_wide_text() {
        assert_eq!(VALUE_NAME, "Mend");
        assert_eq!(wide("Run"), vec![b'R' as u16, b'u' as u16, b'n' as u16, 0]);
    }
}
