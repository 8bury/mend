use std::collections::HashMap;
use std::process::Command;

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
    let output = Command::new("hyprctl")
        .args(["activewindow", "-j"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn hyprland_class(json: &str) -> Option<String> {
    let mut rest = json.split_once("\"class\"")?.1;
    rest = rest.split_once(':')?.1.trim_start();
    let value = rest.strip_prefix('"')?;
    let (class, _) = value.split_once('"')?;
    (!class.is_empty()).then(|| class.to_owned())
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
