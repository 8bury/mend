use objc2::rc::autoreleasepool;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSString};

use crate::Error;

const FILE_PROMISE_TYPES: &[&str] = &[
    "com.apple.pasteboard.promised-file-url",
    "com.apple.pasteboard.promised-file-content-type",
    "com.apple.pasteboard.promised-suggested-file-name",
    "com.apple.NSFilePromiseItemMetaData",
];

const EMPTY_SNAPSHOT: Snapshot = Snapshot { items: Vec::new() };

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Snapshot {
    items: Vec<Vec<Flavor>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Flavor {
    data_type: String,
    data: Vec<u8>,
}

pub(crate) fn snapshot() -> Result<Snapshot, Error> {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        let Some(items) = pasteboard.pasteboardItems() else {
            return Ok(EMPTY_SNAPSHOT);
        };
        let mut snapshot = Vec::with_capacity(items.count());
        for item in &items {
            let mut flavors = Vec::new();
            for data_type in &item.types() {
                let name = data_type.to_string();
                if is_file_promise(&name) {
                    continue;
                }
                let Some(data) = item.dataForType(&data_type) else {
                    continue;
                };
                flavors.push(Flavor {
                    data_type: name,
                    data: data.to_vec(),
                });
            }
            snapshot.push(flavors);
        }
        Ok(Snapshot { items: snapshot })
    })
}

fn is_file_promise(data_type: &str) -> bool {
    FILE_PROMISE_TYPES
        .iter()
        .any(|promise| promise.eq_ignore_ascii_case(data_type))
}

pub(crate) fn text() -> Result<Option<String>, Error> {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        Ok(pasteboard
            .stringForType(unsafe { NSPasteboardTypeString })
            .map(|text| text.to_string()))
    })
}

pub(crate) fn change_count() -> Result<u64, Error> {
    autoreleasepool(|_| {
        let count = NSPasteboard::generalPasteboard().changeCount();
        Ok(u64::try_from(count).unwrap_or_default())
    })
}

pub(crate) fn clear() -> Result<(), Error> {
    autoreleasepool(|_| {
        NSPasteboard::generalPasteboard().clearContents();
        Ok(())
    })
}

pub(crate) fn set_text(text: &str) -> Result<(), Error> {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        let text = NSString::from_str(text);
        if !pasteboard.setString_forType(&text, unsafe { NSPasteboardTypeString }) {
            return Err(Error::Failed("could not write the clipboard".into()));
        }
        Ok(())
    })
}

pub(crate) fn restore(snapshot: &Snapshot) -> Result<(), Error> {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        pasteboard.clearContents();
        let mut items = Vec::with_capacity(snapshot.items.len());
        for flavors in &snapshot.items {
            let item = NSPasteboardItem::new();
            let mut written = 0;
            for flavor in flavors {
                let data = NSData::with_bytes(&flavor.data);
                let data_type = NSString::from_str(&flavor.data_type);
                if item.setData_forType(&data, &data_type) {
                    written += 1;
                }
            }
            if written > 0 {
                items.push(item);
            }
        }
        if items.is_empty() {
            return Ok(());
        }
        let objects = items
            .iter()
            .map(|item| ProtocolObject::from_ref(&**item))
            .collect::<Vec<&ProtocolObject<dyn NSPasteboardWriting>>>();
        let objects = NSArray::from_slice(&objects);
        if !pasteboard.writeObjects(&objects) {
            return Err(Error::Failed("could not restore the clipboard".into()));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_promise_is_never_read_or_restored() {
        for data_type in FILE_PROMISE_TYPES {
            assert!(is_file_promise(data_type), "{data_type}");
            assert!(is_file_promise(&data_type.to_lowercase()), "{data_type}");
        }
    }

    #[test]
    fn ordinary_clipboard_types_are_preserved() {
        for data_type in ["public.utf8-plain-text", "public.html", "public.png"] {
            assert!(!is_file_promise(data_type), "{data_type}");
        }
    }

    #[test]
    fn an_empty_snapshot_has_nothing_to_restore() {
        assert!(EMPTY_SNAPSHOT.items.is_empty());
    }
}
