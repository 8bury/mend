use rune::{Color, El, Tx};
use rune_kit::Button;

use super::Ui;
use super::layout::{self, Paint};
use super::{keycaps, shortcut_control};
use crate::shortcut::{self, Owner};

const BIND_TARGET: &str = "global, app.mend:check-selection";

pub fn pane(ui: &Ui, p: Paint) -> El {
    let mut page = layout::page("general-pane");
    if let Some(file) = file_section(ui, p) {
        page = page.child(file);
    }
    page.child(shortcut_section(ui, p))
        .child(startup_section(ui, p))
        .child(setup_section(ui, p))
}

fn file_section(ui: &Ui, p: Paint) -> Option<El> {
    let mut rows: Vec<El> = Vec::new();
    if let Some(error) = &ui.file_error {
        let note = format!(
            "settings.toml has a problem: {error}. Mend is using the defaults; saving will keep a backup."
        );
        let index = rows.len();
        rows.push(file_row(p, index, p.danger(), note));
    }
    for warning in &ui.file_warnings {
        let note = format!("settings.toml has a problem: {warning}.");
        let index = rows.len();
        rows.push(file_row(p, index, p.warning(), note));
    }
    (!rows.is_empty()).then(|| layout::section(p, "file", "Settings file", rows))
}

fn file_row(p: Paint, index: usize, color: Color, note: String) -> El {
    layout::setting_row(
        p,
        &format!("file-note-{index}"),
        "settings.toml",
        layout::icon_title(
            p,
            &rune_theme_opencode::icons::WARNING,
            color,
            "settings.toml",
        ),
        vec![layout::error_text(color, note)],
        rune::el().key(format!("file-note-none-{index}")),
    )
}

fn shortcut_section(ui: &Ui, p: Paint) -> El {
    let mut rows = Vec::new();
    let mut lines = Vec::new();
    match ui.owner {
        Owner::App => {
            lines.push(layout::description(
                p,
                "Press it in any app to check the selected text.",
            ));
        }
        Owner::Hyprland => {
            lines.push(layout::description(p, "Added in your Hyprland config."));
        }
        Owner::Desktop => {
            lines.push(layout::description(
                p,
                "Change it in your desktop's keyboard shortcut settings.",
            ));
        }
    }
    if let Some(message) = &ui.shortcut_error {
        lines.push(layout::error_text(p.danger(), message.clone()));
    }
    let control = match ui.owner {
        Owner::App => shortcut_control(ui, p),
        Owner::Hyprland | Owner::Desktop => keycaps(ui, p),
    };
    rows.push(layout::plain_row(
        p,
        "check-selection",
        "Check selection",
        lines,
        control,
    ));
    if ui.owner == Owner::Hyprland {
        rows.push(bind_block(ui, p));
    }
    layout::section(p, "shortcut", "Shortcut", rows)
}

pub fn bind_line(accelerator: Option<&str>) -> String {
    let chord = shortcut::parse(accelerator.unwrap_or_default());
    let modifiers = chord.modifiers();
    let mut names: Vec<&str> = Vec::with_capacity(4);
    if modifiers.ctrl {
        names.push("CTRL");
    }
    if modifiers.alt {
        names.push("ALT");
    }
    if modifiers.shift {
        names.push("SHIFT");
    }
    if modifiers.logo {
        names.push("SUPER");
    }
    let key = chord.keycaps().pop().unwrap_or_default();
    format!("bind = {}, {key}, {BIND_TARGET}", names.join(" "))
}

fn bind_block(ui: &Ui, p: Paint) -> El {
    let bind = bind_line(ui.saved.shortcut.as_deref());
    let copy = bind.clone();
    rune::col()
        .key("hyprland-bind")
        .w_full()
        .label("Hyprland bind")
        .px(layout::ROW_PX)
        .py(10.0)
        .gap(6.0)
        .child(
            rune::row()
                .key("bind-head")
                .w_full()
                .min_h(layout::LABEL_LINE)
                .items_start()
                .justify_between()
                .gaps(8.0, 24.0)
                .child(layout::title_text(p, "Hyprland bind"))
                .child(copy_button(p, copy)),
        )
        .child(layout::mono(p, bind))
}

fn copy_button(p: Paint, bind: String) -> El {
    Button::new("Copy")
        .on_press_tx(move |_: &mut Ui, tx: &mut Tx| {
            tx.copy(bind.clone());
        })
        .build(p.k)
        .key("copy-bind")
}

fn startup_section(ui: &Ui, p: Paint) -> El {
    let mut lines = Vec::new();
    let control = if ui.login_supported {
        if let Some(message) = &ui.login_error {
            lines.push(layout::error_text(p.danger(), message.clone()));
        } else if let Some(note) = &ui.login_note {
            lines.push(layout::description(p, note.clone()));
        } else {
            lines.push(layout::description(p, "Opens Mend when you log in."));
        }
        rune_kit::Switch::new(ui.login_on)
            .label("Launch at login")
            .hide_label()
            .on_toggle(|ui: &mut Ui| ui.toggle_login(!ui.login_on))
            .build(p.k)
            .key("login-switch")
    } else {
        let note = ui
            .login_note
            .clone()
            .unwrap_or_else(|| startup_note(cfg!(target_os = "macos")).to_string());
        lines.push(layout::description(p, note));
        rune::el().key("login-none")
    };
    let row = layout::plain_row(p, "login", "Launch at login", lines, control);
    layout::section(p, "startup", "Startup", vec![row])
}

fn startup_note(macos: bool) -> &'static str {
    if macos {
        "Launch at login works only when Mend runs from Applications."
    } else {
        "This desktop does not let Mend start with your session."
    }
}

fn setup_section(ui: &Ui, p: Paint) -> El {
    let rows = if ui.problems.is_empty() {
        vec![layout::setting_row(
            p,
            "all-set",
            "All set",
            layout::icon_title(
                p,
                &rune_theme_opencode::icons::CIRCLE_CHECK,
                p.success(),
                "All set",
            ),
            vec![layout::description(
                p,
                "Mend has everything it needs on this computer.",
            )],
            rune::el().key("all-set-none"),
        )]
    } else {
        ui.problems
            .iter()
            .enumerate()
            .map(|(index, problem)| {
                layout::setting_row(
                    p,
                    &format!("problem-{index}"),
                    problem,
                    layout::icon_title(
                        p,
                        &rune_theme_opencode::icons::WARNING,
                        p.warning(),
                        problem,
                    ),
                    Vec::new(),
                    rune::el().key(format!("problem-none-{index}")),
                )
            })
            .collect()
    };
    layout::section(p, "setup", "Setup", rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Pane, Ui, view};
    use rune::{Env, Runtime};

    const LONG: &str = "no way to send keys on this desktop: install wtype, or use a desktop with the RemoteDesktop portal";

    fn frame(dark: bool, size: (f32, f32), owner: Owner) -> Runtime<Ui> {
        let mut state = Ui::detached();
        state.pane = Pane::General;
        state.dark = Some(dark);
        state.owner = owner;
        let mut rt = Runtime::new(
            state,
            view,
            size,
            Env {
                system_dark: dark,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        rt
    }

    fn rect(rt: &Runtime<Ui>, key: &str) -> [f32; 4] {
        rt.presented(key)
            .unwrap_or_else(|| panic!("{key} is on screen"))
            .0
    }

    #[test]
    fn the_bind_line_follows_the_chord_in_settings() {
        assert_eq!(bind_line(None), crate::shortcut::BIND);
        assert_eq!(
            bind_line(Some("ctrl+alt+j")),
            "bind = CTRL ALT, J, global, app.mend:check-selection"
        );
        assert_eq!(
            bind_line(Some("super+shift+k")),
            "bind = SHIFT SUPER, K, global, app.mend:check-selection"
        );
        assert_eq!(
            bind_line(Some("f9")),
            "bind = , F9, global, app.mend:check-selection"
        );
    }

    #[test]
    fn the_bind_line_keeps_to_one_line_at_the_minimum_window_size() {
        for size in [(720.0, 516.0), (860.0, 620.0)] {
            let rt = frame(true, size, Owner::Hyprland);
            let code = rect(&rt, "hyprland-bind/code");
            let card = rect(&rt, "shortcut/card");
            assert!(
                code[3] <= 20.0,
                "the command stays on one line at {size:?}: {}",
                code[3]
            );
            assert!(
                code[0] + code[2] <= card[0] + card[2],
                "and inside the card at {size:?}"
            );
            assert!(
                code[1] > rect(&rt, "hyprland-bind/bind-head")[1],
                "under its caption"
            );
        }
    }

    #[test]
    fn a_long_setup_problem_wraps_inside_the_card() {
        let mut state = Ui::detached();
        state.pane = Pane::General;
        state.dark = Some(true);
        state.problems = vec![LONG.to_string()];
        let mut rt = Runtime::new(
            state,
            view,
            (720.0, 516.0),
            Env {
                system_dark: true,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        let label = rect(&rt, "problem-0/copy/title/label");
        let card = rect(&rt, "setup/card");
        assert!(
            label[3] > 20.0,
            "the message takes more than one line: {}",
            label[3]
        );
        assert!(
            label[0] + label[2] <= card[0] + card[2],
            "it stays inside the card: {} vs {}",
            label[0] + label[2],
            card[0] + card[2]
        );
    }

    #[test]
    fn the_startup_row_names_the_macos_reason_when_it_cannot_start_at_login() {
        assert!(
            startup_note(true).contains("Applications"),
            "macOS is about where the app runs from, not about the desktop"
        );
        assert!(!startup_note(true).contains("This desktop"));
        assert_eq!(
            startup_note(false),
            "This desktop does not let Mend start with your session."
        );
    }

    #[test]
    fn the_startup_row_says_why_launch_at_login_is_unavailable() {
        let mut state = Ui::detached();
        state.pane = Pane::General;
        state.dark = Some(true);
        state.login_supported = false;
        state.login_note = Some("Move Mend to Applications to start at login.".to_string());
        let mut rt = Runtime::new(
            state,
            view,
            (860.0, 620.0),
            Env {
                system_dark: true,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        assert!(rt.find("login-none").is_some());
        let shown = rt
            .elements()
            .into_iter()
            .filter(|e| e.path.contains("login"))
            .filter_map(|e| e.text)
            .any(|words| words.contains("Move Mend to Applications"));
        assert!(shown, "the row says where Mend has to live");
    }

    #[test]
    fn every_shortcut_description_is_a_full_sentence() {
        for owner in [Owner::App, Owner::Hyprland, Owner::Desktop] {
            let rt = frame(true, (860.0, 620.0), owner);
            let descriptions: Vec<String> = rt
                .elements()
                .into_iter()
                .filter(|e| {
                    e.key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("description"))
                })
                .filter_map(|e| e.text)
                .collect();
            assert!(!descriptions.is_empty(), "{owner:?} shows a description");
            for words in descriptions {
                assert!(words.ends_with('.'), "{words:?} ends with a full stop");
            }
        }
    }
}
