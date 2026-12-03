use rune::{El, Tx, text};
use rune_kit::Button;

use super::Ui;
use super::layout::{self, Paint};

const PRIVACY: &str = "Checks run on your computer. Nothing leaves it.";

const CREDITS: [(&str, &str, &str); 5] = [
    ("Harper", "Spelling and grammar checking", "Apache-2.0"),
    ("ONNX Runtime", "Running the local grammar model", "MIT"),
    (
        "Unbabel GEC-T5",
        "The grammar model Mend downloads",
        "Apache-2.0",
    ),
    ("Rune", "The window toolkit", "MIT"),
    (
        "Platform code adapted from Hex",
        "Reading the selection and pasting over it",
        "MIT",
    ),
];

pub fn pane(ui: &Ui, p: Paint) -> El {
    layout::page("about-pane")
        .child(mend_section(ui, p))
        .child(credits_section(p))
}

fn mend_section(ui: &Ui, p: Paint) -> El {
    let folder = ui
        .store()
        .folder()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    let mut rows = vec![
        layout::plain_row(
            p,
            "version",
            "Version",
            Vec::new(),
            text(super::VERSION)
                .key("version-value")
                .font(p.k.ty.ui)
                .color(p.muted()),
        ),
        layout::plain_row(
            p,
            "privacy",
            "Private by design",
            vec![layout::description(p, PRIVACY)],
            rune::el().key("privacy-none"),
        ),
    ];
    if !folder.is_empty() {
        rows.push(layout::setting_row(
            p,
            "folder",
            "Settings folder",
            layout::title_text(p, "Settings folder"),
            vec![layout::mono(p, folder.clone())],
            open_button(p, folder),
        ));
    }
    layout::section(p, "mend", "Mend", rows)
}

fn open_button(p: Paint, folder: String) -> El {
    Button::new("Open")
        .on_press_tx(move |_: &mut Ui, tx: &mut Tx| {
            let _ = tx.open_path(folder.clone());
        })
        .build(p.k)
        .key("open-folder")
}

fn credits_section(p: Paint) -> El {
    let rows = CREDITS
        .iter()
        .enumerate()
        .map(|(index, (name, what, licence))| {
            layout::plain_row(
                p,
                &format!("credit-{index}"),
                name,
                vec![layout::description(p, *what)],
                text(*licence)
                    .key("licence")
                    .font(layout::DESCRIPTION)
                    .color(p.faint()),
            )
        })
        .collect();
    layout::section(p, "credits", "Credits", rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_credits_name_onnx_runtime_and_the_model_licence() {
        let credit = |name: &str| {
            CREDITS
                .iter()
                .find(|(credit, ..)| *credit == name)
                .unwrap_or_else(|| panic!("{name} is credited"))
        };
        assert_eq!(credit("ONNX Runtime").2, "MIT");
        assert_eq!(credit("Unbabel GEC-T5").2, "Apache-2.0");
        assert_eq!(credit("Harper").2, "Apache-2.0");
    }
}
