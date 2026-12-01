use std::ffi::OsStr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Session {
    X11,
    Wayland,
}

impl Session {
    pub(crate) fn detect() -> Self {
        Self::from_wayland_display(std::env::var_os("WAYLAND_DISPLAY").as_deref())
    }

    fn from_wayland_display(display: Option<&OsStr>) -> Self {
        if display.is_some_and(|display| !display.is_empty()) {
            Self::Wayland
        } else {
            Self::X11
        }
    }

    pub(crate) fn is_wayland(self) -> bool {
        self == Self::Wayland
    }
}

pub(crate) fn closes_idle_remote_desktop() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .as_deref()
        .is_none_or(closes_idle_remote_desktop_on)
}

fn closes_idle_remote_desktop_on(desktops: &str) -> bool {
    !desktops
        .split(':')
        .any(|desktop| desktop.eq_ignore_ascii_case("KDE"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kde_keeps_its_remote_desktop_session() {
        for desktops in ["KDE", "kde", "KDE:GNOME"] {
            assert!(!closes_idle_remote_desktop_on(desktops), "{desktops}");
        }
        for desktops in ["GNOME", "ubuntu:GNOME", "sway", "Hyprland", "XFCE", ""] {
            assert!(closes_idle_remote_desktop_on(desktops), "{desktops}");
        }
    }

    #[test]
    fn backend_selection_follows_wayland_display() {
        for display in [None, Some(OsStr::new(""))] {
            assert_eq!(Session::from_wayland_display(display), Session::X11);
        }
        for display in ["wayland-0", "/run/user/1000/wayland-1"] {
            assert_eq!(
                Session::from_wayland_display(Some(OsStr::new(display))),
                Session::Wayland
            );
        }
    }
}
