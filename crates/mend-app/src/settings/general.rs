use rune::{El, Tx};
use rune_kit::Button;

use super::layout::{self, Paint};
use super::{Ui, keycaps, shortcut_control};
use crate::shortcut::{BIND, Owner};

pub fn pane(ui: &Ui, p: Paint) -> El {
    layout::page("general-pane")
        .child(shortcut_section(ui, p))
        .child(startup_section(ui, p))
        .child(setup_section(ui, p))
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
        Owner::Hyprland => lines.push(layout::description(p, "Set in your Hyprland config")),
        Owner::Desktop => {
            lines.push(layout::description(
                p,
                "Change it in your desktop's keyboard shortcut settings",
            ));
        }
    }
    if let Some(message) = &ui.shortcut_error {
        lines.push(layout::tinted(p.danger(), message.clone()));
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
        rows.push(layout::setting_row(
            p,
            "hyprland-bind",
            "Hyprland bind",
            layout::mono(p, BIND),
            Vec::new(),
            copy_button(p),
        ));
    }
    layout::section(p, "shortcut", "Shortcut", rows)
}

fn copy_button(p: Paint) -> El {
    Button::new("Copy")
        .on_press_tx(|_: &mut Ui, tx: &mut Tx| {
            tx.copy(BIND);
        })
        .build(p.k)
        .key("copy-bind")
}

fn startup_section(ui: &Ui, p: Paint) -> El {
    let mut lines = Vec::new();
    let control = if ui.login_supported {
        if let Some(message) = &ui.login_error {
            lines.push(layout::tinted(p.danger(), message.clone()));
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
        lines.push(layout::description(
            p,
            "This desktop does not let Mend start with your session.",
        ));
        rune::el().key("login-none")
    };
    let row = layout::plain_row(p, "login", "Launch at login", lines, control);
    layout::section(p, "startup", "Startup", vec![row])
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
