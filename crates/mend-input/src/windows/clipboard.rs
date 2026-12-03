use std::ptr;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

use crate::Error;

const OPEN_ATTEMPTS: usize = 10;
const OPEN_RETRY: Duration = Duration::from_millis(20);

const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_PALETTE: u32 = 9;
const CF_ENHMETAFILE: u32 = 14;
const CF_OWNERDISPLAY: u32 = 0x0080;
const HANDLE_ONLY_FORMATS: [u32; 5] = [
    CF_BITMAP,
    CF_METAFILEPICT,
    CF_PALETTE,
    CF_ENHMETAFILE,
    CF_OWNERDISPLAY,
];

const REGISTERED_FORMAT_FLOOR: u32 = 0xc000;

const TRANSIENT_FORMATS: [&str; 2] = ["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"];

const TRANSIENT_FLAG: [u8; 4] = 0_u32.to_le_bytes();

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Snapshot {
    formats: Vec<Flavor>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Flavor {
    format: u32,
    name: Option<String>,
    data: Vec<u8>,
}

struct Open;

impl Open {
    fn new() -> Result<Self, Error> {
        for attempt in 0..OPEN_ATTEMPTS {
            if attempt > 0 {
                thread::sleep(OPEN_RETRY);
            }
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Ok(Self);
            }
        }
        Err(Error::Failed(
            "another program is holding the Windows clipboard".into(),
        ))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

pub(crate) fn snapshot() -> Result<Snapshot, Error> {
    let _clipboard = Open::new()?;
    let mut formats = Vec::new();
    let mut format = 0;
    loop {
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            break;
        }
        if HANDLE_ONLY_FORMATS.contains(&format) {
            continue;
        }
        let Some(data) = read(format) else {
            continue;
        };
        formats.push(Flavor {
            format,
            name: registered_name(format),
            data,
        });
    }
    Ok(Snapshot { formats })
}

pub(crate) fn text() -> Result<Option<String>, Error> {
    let _clipboard = Open::new()?;
    Ok(read(u32::from(CF_UNICODETEXT)).map(|data| utf16(&data)))
}

pub(crate) fn clear() -> Result<(), Error> {
    let _clipboard = Open::new()?;
    empty()
}

pub(crate) fn set_text(text: &str) -> Result<(), Error> {
    write_text(text, &[])
}

pub(crate) fn set_transient_text(text: &str) -> Result<(), Error> {
    write_text(text, &TRANSIENT_FORMATS)
}

fn write_text(text: &str, transient: &[&str]) -> Result<(), Error> {
    let memory = Memory::new(&utf16_bytes(text))?;
    let flags = transient
        .iter()
        .map(|name| register(name))
        .filter(|format| *format != 0)
        .map(|format| Memory::new(&TRANSIENT_FLAG).map(|memory| (format, memory)))
        .collect::<Result<Vec<_>, Error>>()?;
    let _clipboard = Open::new()?;
    empty()?;
    memory.install(u32::from(CF_UNICODETEXT))?;
    for (format, flag) in flags {
        let _ = flag.install(format);
    }
    Ok(())
}

pub(crate) fn restore(snapshot: &Snapshot) -> Result<(), Error> {
    let _clipboard = Open::new()?;
    empty()?;
    let mut problem: Option<Error> = None;
    for flavor in &snapshot.formats {
        let format = match &flavor.name {
            Some(name) => register(name),
            None => flavor.format,
        };
        if format == 0 {
            continue;
        }
        let written = Memory::new(&flavor.data).and_then(|memory| memory.install(format));
        if problem.is_none() {
            problem = written.err();
        }
    }
    problem.map_or(Ok(()), Err)
}

pub(crate) fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

#[cfg(test)]
pub(crate) fn for_test(data: &[u8]) -> Snapshot {
    Snapshot {
        formats: vec![Flavor {
            format: u32::from(CF_UNICODETEXT),
            name: None,
            data: data.to_vec(),
        }],
    }
}

fn read(format: u32) -> Option<Vec<u8>> {
    let handle: HANDLE = unsafe { GetClipboardData(format) };
    if handle.is_null() {
        return None;
    }
    let size = unsafe { GlobalSize(handle) };
    if size == 0 {
        return None;
    }
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        return None;
    }
    let data = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size) }.to_vec();
    unsafe { GlobalUnlock(handle) };
    Some(data)
}

fn empty() -> Result<(), Error> {
    if unsafe { EmptyClipboard() } == 0 {
        return Err(Error::Failed(
            "could not clear the Windows clipboard".into(),
        ));
    }
    Ok(())
}

fn utf16_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(|unit| unit.to_le_bytes())
        .collect()
}

struct Memory(HGLOBAL);

impl Memory {
    fn new(data: &[u8]) -> Result<Self, Error> {
        let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, data.len().max(1)) };
        if memory.is_null() {
            return Err(Error::Failed(
                "could not allocate memory for the Windows clipboard".into(),
            ));
        }
        let pointer = unsafe { GlobalLock(memory) };
        if pointer.is_null() {
            unsafe { GlobalFree(memory) };
            return Err(Error::Failed(
                "could not lock memory for the Windows clipboard".into(),
            ));
        }
        unsafe { ptr::copy_nonoverlapping(data.as_ptr(), pointer.cast::<u8>(), data.len()) };
        unsafe { GlobalUnlock(memory) };
        Ok(Self(memory))
    }

    fn install(self, format: u32) -> Result<(), Error> {
        if unsafe { SetClipboardData(format, self.0) }.is_null() {
            return Err(Error::Failed(
                "could not write a format to the Windows clipboard".into(),
            ));
        }
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        unsafe { GlobalFree(self.0) };
    }
}

fn registered_name(format: u32) -> Option<String> {
    if format < REGISTERED_FORMAT_FLOOR {
        return None;
    }
    let mut buffer = [0_u16; 256];
    let length =
        unsafe { GetClipboardFormatNameW(format, buffer.as_mut_ptr(), buffer.len() as i32) };
    if length <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..length as usize]))
}

fn register(name: &str) -> u32 {
    let wide = name.encode_utf16().chain([0]).collect::<Vec<u16>>();
    unsafe { RegisterClipboardFormatW(wide.as_ptr()) }
}

fn utf16(data: &[u8]) -> String {
    let units = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect::<Vec<u16>>();
    let end = units
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_text_stops_at_its_terminator() {
        let mut data = vec![b'h', 0, b'i', 0];
        data.extend([0, 0]);

        assert_eq!(utf16(&data), "hi");
    }

    #[test]
    fn unpaired_utf16_units_do_not_panic() {
        assert_eq!(utf16(&[0x00, 0xd8]), "\u{fffd}");
    }

    #[test]
    fn written_text_reads_back_unchanged() {
        for text in ["teh cat", "ação", "print('hi')"] {
            assert_eq!(utf16(&utf16_bytes(text)), text);
        }
    }

    #[test]
    fn an_empty_clipboard_format_reads_as_no_text() {
        assert_eq!(utf16(&[]), "");
    }

    #[test]
    fn only_registered_formats_carry_a_name() {
        assert_eq!(registered_name(u32::from(CF_UNICODETEXT)), None);
        assert_eq!(registered_name(CF_BITMAP), None);
    }

    #[test]
    fn transient_text_is_flagged_for_history_and_cloud_sync() {
        assert_eq!(
            TRANSIENT_FORMATS,
            ["CanIncludeInClipboardHistory", "CanUploadToCloudClipboard"]
        );
        assert_eq!(TRANSIENT_FLAG, [0, 0, 0, 0]);
    }

    #[test]
    fn a_written_text_ends_with_a_wide_terminator() {
        assert_eq!(utf16_bytes("hi"), [b'h', 0, b'i', 0, 0, 0]);
        assert_eq!(utf16_bytes(""), [0, 0]);
    }
}
