use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
    self, ZwlrForeignToplevelHandleV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
    self, EVT_TOPLEVEL_OPCODE, ZwlrForeignToplevelManagerV1,
};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, Window};

use crate::linux::clipboard::Selection;

const HYPRCTL_TIMEOUT: Duration = Duration::from_millis(500);
const HYPRCTL_POLL: Duration = Duration::from_millis(10);

pub(crate) fn focused_app(selection: Selection) -> Option<String> {
    match selection {
        Selection::X11 => x11_app(),
        Selection::Wayland => hyprland_app().or_else(wayland_app),
    }
}

fn hyprland_app() -> Option<String> {
    let signature = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    if signature.is_empty() {
        return None;
    }
    hyprland_class(&hyprctl_active_window()?)
}

fn hyprctl_active_window() -> Option<String> {
    let mut command = Command::new("hyprctl");
    command.args(["activewindow", "-j"]);
    run_json(command, HYPRCTL_TIMEOUT)
}

fn run_json(mut command: Command, timeout: Duration) -> Option<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut stdout = Vec::new();
                child.stdout.take()?.read_to_end(&mut stdout).ok()?;
                return String::from_utf8(stdout).ok();
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(HYPRCTL_POLL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn hyprland_class(json: &str) -> Option<String> {
    let bytes = json.as_bytes();
    let mut depth = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'{' | b'[' => {
                depth += 1;
                index += 1;
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            b'"' => {
                let (text, next) = json_string(bytes, index)?;
                index = skip_space(bytes, next);
                if depth != 1 || bytes.get(index) != Some(&b':') {
                    continue;
                }
                index = skip_space(bytes, index + 1);
                if text != "class" {
                    continue;
                }
                let (class, after) = json_string(bytes, index)?;
                index = after;
                if !class.is_empty() {
                    return Some(class);
                }
            }
            _ => index += 1,
        }
    }
    None
}

fn skip_space(bytes: &[u8], mut index: usize) -> usize {
    while bytes
        .get(index)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        index += 1;
    }
    index
}

fn json_string(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut text = String::new();
    let mut index = start + 1;
    loop {
        let byte = *bytes.get(index)?;
        match byte {
            b'"' => return Some((text, index + 1)),
            b'\\' => {
                index += 1;
                match *bytes.get(index)? {
                    b'"' => text.push('"'),
                    b'\\' => text.push('\\'),
                    b'/' => text.push('/'),
                    b'b' => text.push('\u{8}'),
                    b'f' => text.push('\u{c}'),
                    b'n' => text.push('\n'),
                    b'r' => text.push('\r'),
                    b't' => text.push('\t'),
                    b'u' => {
                        let code = escape_code(bytes, index + 1)?;
                        text.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
                        index += 4;
                    }
                    _ => return None,
                }
                index += 1;
            }
            byte if byte < 0x20 => return None,
            _ => {
                let rest = std::str::from_utf8(&bytes[index..]).ok()?;
                let character = rest.chars().next()?;
                text.push(character);
                index += character.len_utf8();
            }
        }
    }
}

fn escape_code(bytes: &[u8], start: usize) -> Option<u32> {
    let digits = bytes.get(start..start + 4)?;
    let digits = std::str::from_utf8(digits).ok()?;
    u32::from_str_radix(digits, 16).ok()
}

fn x11_app() -> Option<String> {
    let (connection, screen) = x11rb::connect(None).ok()?;
    let root = connection.setup().roots.get(screen)?.root;
    let active = intern(&connection, b"_NET_ACTIVE_WINDOW")?;
    let window: Window = property(&connection, root, active, AtomEnum::WINDOW.into())?;
    if window == 0 {
        return None;
    }
    let raw = connection
        .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)
        .ok()?
        .reply()
        .ok()?
        .value;
    wm_class(&raw).or_else(|| process_app(&connection, window))
}

fn process_app(connection: &impl x11rb::connection::Connection, window: Window) -> Option<String> {
    let pid = intern(connection, b"_NET_WM_PID")?;
    let pid = property(connection, window, pid, AtomEnum::CARDINAL.into())?;
    process_name(pid)
}

fn process_name(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .as_deref()
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .or_else(|| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
}

fn wm_class(raw: &[u8]) -> Option<String> {
    let mut parts = raw
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned());
    let instance = parts.next()?;
    parts.next().or(Some(instance))
}

fn intern(connection: &impl x11rb::connection::Connection, name: &[u8]) -> Option<u32> {
    Some(connection.intern_atom(true, name).ok()?.reply().ok()?.atom)
}

fn property(
    connection: &impl x11rb::connection::Connection,
    window: Window,
    property: u32,
    kind: u32,
) -> Option<u32> {
    connection
        .get_property(false, window, property, kind, 0, 1)
        .ok()?
        .reply()
        .ok()?
        .value32()?
        .next()
}

#[derive(Default)]
struct Toplevel {
    app_id: Option<String>,
    activated: bool,
}

#[derive(Default)]
struct Toplevels(HashMap<ObjectId, Toplevel>);

impl Dispatch<WlRegistry, GlobalListContents> for Toplevels {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Toplevels {
    fn event(
        _: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        _: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(Toplevels, ZwlrForeignToplevelManagerV1, [
        EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for Toplevels {
    fn event(
        toplevels: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let toplevel = toplevels.0.entry(handle.id()).or_default();
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                toplevel.app_id = Some(app_id);
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state } => {
                toplevel.activated = state
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|bytes| u32::from_ne_bytes(*bytes))
                    .any(|state| state == zwlr_foreign_toplevel_handle_v1::State::Activated as u32);
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                toplevels.0.remove(&handle.id());
                handle.destroy();
            }
            _ => {}
        }
    }
}

fn wayland_app() -> Option<String> {
    let connection = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<Toplevels>(&connection).ok()?;
    let manager: ZwlrForeignToplevelManagerV1 = globals.bind(&queue.handle(), 1..=3, ()).ok()?;
    let mut toplevels = Toplevels::default();
    queue.roundtrip(&mut toplevels).ok()?;
    queue.roundtrip(&mut toplevels).ok()?;
    manager.stop();
    toplevels
        .0
        .into_values()
        .find(|toplevel| toplevel.activated)?
        .app_id
        .filter(|app_id| !app_id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn hyprland_names_the_active_window_class() {
        let json = r#"{"address": "0x55d", "mapped": true, "class": "kitty", "title": "vim", "workspace": {"id": 1}}"#;
        assert_eq!(hyprland_class(json).as_deref(), Some("kitty"));
    }

    #[test]
    fn a_hyprland_window_without_a_class_names_nothing() {
        assert_eq!(hyprland_class(r#"{"address": "0x1", "title": "x"}"#), None);
        assert_eq!(hyprland_class(r#"{"class": ""}"#), None);
        assert_eq!(hyprland_class("not json"), None);
    }

    #[test]
    fn a_title_that_mentions_the_class_field_does_not_hide_the_class() {
        let json = r#"{"title": "the \"class\": \"emacs\" window", "class": "kitty"}"#;
        assert_eq!(hyprland_class(json).as_deref(), Some("kitty"));
    }

    #[test]
    fn a_nested_class_is_not_the_windows_class() {
        let json = r#"{"title": "x", "workspace": {"class": "nested"}, "class": "kitty"}"#;
        assert_eq!(hyprland_class(json).as_deref(), Some("kitty"));
    }

    #[test]
    fn a_class_with_an_escaped_quote_reads_back_whole() {
        let json = r#"{"class": "a \"quoted\" app"}"#;
        assert_eq!(hyprland_class(json).as_deref(), Some("a \"quoted\" app"));
        assert_eq!(
            hyprland_class(r#"{"class": "kitty\u002dapp"}"#).as_deref(),
            Some("kitty\u{2d}app")
        );
    }

    #[test]
    fn a_hyprctl_that_never_answers_is_given_up_on() {
        let started = Instant::now();
        let output = run_json(shell("sleep 10"), Duration::from_millis(100));
        assert_eq!(output, None);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the capture waits for the timeout, not for the compositor"
        );
    }

    #[test]
    fn a_hyprctl_that_answers_reads_its_window() {
        let output = run_json(
            shell(r#"printf '%s' '{"class": "kitty"}'"#),
            HYPRCTL_TIMEOUT,
        );
        assert_eq!(output.as_deref(), Some(r#"{"class": "kitty"}"#));
        assert_eq!(
            run_json(shell("echo out; echo oops >&2; exit 3"), HYPRCTL_TIMEOUT),
            None,
            "a hyprctl that fails names no window"
        );
    }

    #[test]
    fn an_x11_window_class_prefers_the_class_over_the_instance() {
        assert_eq!(wm_class(b"kitty\0kitty\0").as_deref(), Some("kitty"));
        assert_eq!(
            wm_class(b"gnome-terminal-server\0Gnome-terminal\0").as_deref(),
            Some("Gnome-terminal")
        );
    }

    #[test]
    fn an_x11_window_class_without_a_class_falls_back_to_the_instance() {
        assert_eq!(wm_class(b"Alacritty\0").as_deref(), Some("Alacritty"));
        assert_eq!(wm_class(b""), None);
    }

    #[test]
    fn a_window_without_a_class_names_its_process() {
        let name = process_name(std::process::id()).expect("the test process has a name");
        assert!(!name.is_empty(), "{name}");
        assert_eq!(name, name.to_ascii_lowercase(), "{name}");
        assert_eq!(process_name(0), None, "pid 0 has no process");
    }
}
