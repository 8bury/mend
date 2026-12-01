#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Plan {
    pub(crate) shifted: bool,
    pub(crate) select_all: bool,
}

const PLAIN: Plan = Plan {
    shifted: false,
    select_all: true,
};

const TERMINAL: Plan = Plan {
    shifted: true,
    select_all: false,
};

const TERMINALS: &[&str] = &[
    "kitty",
    "net.kovidgoyal.kitty",
    "alacritty",
    "org.alacritty",
    "foot",
    "footclient",
    "wezterm",
    "org.wezfurlong.wezterm",
    "com.github.wez.wezterm",
    "wezterm-gui",
    "ghostty",
    "com.mitchellh.ghostty",
    "konsole",
    "org.kde.konsole",
    "gnome-terminal",
    "gnome-terminal-server",
    "org.gnome.terminal",
    "org.gnome.console",
    "kgx",
    "xterm",
    "urxvt",
    "st",
    "st-256color",
    "tilix",
    "terminator",
    "xfce4-terminal",
    "lxterminal",
    "warp",
    "dev.warp.warp-stable",
    "rio",
    "contour",
    "blackbox",
    "ptyxis",
    "org.gnome.ptyxis",
    "com.apple.terminal",
    "com.googlecode.iterm2",
    "windowsterminal",
    "conhost",
    "cmd",
    "powershell",
    "pwsh",
    "mintty",
];

pub(crate) fn plan(app: Option<&str>) -> Plan {
    match app.map(name) {
        Some(name) if TERMINALS.contains(&name.as_str()) => TERMINAL,
        _ => PLAIN,
    }
}

fn name(app: &str) -> String {
    let last = app
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(app)
        .trim()
        .to_ascii_lowercase();
    for suffix in [".exe", ".desktop"] {
        if let Some(stem) = last.strip_suffix(suffix) {
            return stem.to_owned();
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_terminal_switches_to_the_shifted_chords() {
        for app in [
            "kitty",
            "org.wezfurlong.wezterm",
            "com.mitchellh.ghostty",
            "konsole",
            "org.kde.konsole",
            "gnome-terminal-server",
            "org.gnome.terminal",
            "kgx",
            "xterm",
            "urxvt",
            "st-256color",
            "tilix",
            "terminator",
            "xfce4-terminal",
            "lxterminal",
            "ptyxis",
            "org.gnome.ptyxis",
        ] {
            assert_eq!(plan(Some(app)), TERMINAL, "{app}");
            assert_eq!(plan(Some(app)), TERMINAL, "{app}");
        }
    }

    #[test]
    fn windows_and_macos_identifiers_match_their_process_names() {
        for app in [
            r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.0.0.0_x64__8wekyb3d8bbwe\WindowsTerminal.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            r"C:\Windows\System32\conhost.exe",
            r"C:\Windows\System32\cmd.exe",
            r"C:\Program Files\WezTerm\wezterm-gui.exe",
            r"C:\Program Files\Alacritty\alacritty.exe",
            r"C:\Program Files\Git\usr\bin\mintty.exe",
            "com.apple.Terminal",
            "com.googlecode.iterm2",
            "dev.warp.Warp-Stable",
            "net.kovidgoyal.kitty",
        ] {
            assert_eq!(plan(Some(app)), TERMINAL, "{app}");
        }
    }

    #[test]
    fn a_desktop_file_and_stray_spacing_still_name_a_terminal() {
        assert_eq!(plan(Some("org.gnome.Terminal.desktop")), TERMINAL);
        assert_eq!(plan(Some(" kitty ")), TERMINAL);
        assert_eq!(plan(Some("KITTY")), TERMINAL);
    }

    #[test]
    fn other_applications_keep_the_plain_chords_and_the_select_all_fallback() {
        for app in [
            "code",
            r"C:\Program Files\Microsoft VS Code\Code.exe",
            "firefox",
            "org.gnome.TextEditor",
            "com.apple.Safari",
            "obsidian",
            "spotify",
            "strawberry",
        ] {
            assert_eq!(plan(Some(app)), PLAIN, "{app}");
            assert_eq!(plan(Some(app)), PLAIN, "{app}");
        }
    }

    #[test]
    fn an_unknown_focused_application_keeps_the_plain_chords() {
        assert_eq!(plan(None), PLAIN);
        assert_eq!(plan(Some("")), PLAIN);
    }
}
