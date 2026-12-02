use rune::{El, col, el, icon, row, text};
use rune_kit::{Button, SegmentedControl, Switch, TextArea};

use super::Ui;
use super::layout::{self, Paint};
use crate::popup::view::diff_el;
use crate::popup::word_diff;
use mend_core::model::ModelId;
use mend_core::settings::DIALECTS;
use mend_core::{Dialect, Tone};

const DOT: f32 = 8.0;

const TONES: [(Tone, &str, &str); 2] = [
    (
        Tone::Casual,
        "Casual",
        "Leaves lowercase, slang like btw and style suggestions alone.",
    ),
    (
        Tone::Formal,
        "Formal",
        "Also checks capitalization, slang and style.",
    ),
];

const VARIANTS: [(Dialect, &str); 2] = [
    (Dialect::American, "American"),
    (Dialect::British, "British"),
];

pub fn pane(ui: &Ui, p: Paint) -> El {
    layout::page("writing-pane")
        .child(checking_section(ui, p))
        .child(try_section(ui, p))
}

fn checking_section(ui: &Ui, p: Paint) -> El {
    layout::section(
        p,
        "checking",
        "Checking",
        vec![
            tone_row(ui, p),
            english_row(ui, p),
            brazilian_row(ui, p),
            model_row(ui, p),
        ],
    )
}

fn tone_row(ui: &Ui, p: Paint) -> El {
    let selected = TONES
        .iter()
        .position(|(tone, ..)| *tone == ui.tone())
        .unwrap_or(0);
    let labels: Vec<&str> = TONES.iter().map(|(_, label, _)| *label).collect();
    let description = TONES[selected].2;
    let mut segments = SegmentedControl::new(&labels, Some(selected))
        .fit()
        .on_pick(|ui: &mut Ui, index: usize, _| {
            if let Some((tone, ..)) = TONES.get(index) {
                ui.set_tone(*tone);
            }
        });
    for (index, (_, label, _)) in TONES.iter().enumerate() {
        segments = segments.controls(index, format!("tone-{}", label.to_lowercase()));
    }
    layout::plain_row(
        p,
        "tone-row",
        "Tone",
        vec![layout::description(p, description)],
        segments.build(p.k).key("tone"),
    )
}

fn english_row(ui: &Ui, p: Paint) -> El {
    let selected = DIALECTS
        .iter()
        .position(|dialect| *dialect == ui.dialect())
        .unwrap_or(0);
    let labels: Vec<&str> = DIALECTS
        .iter()
        .map(|dialect| {
            VARIANTS
                .iter()
                .find(|(variant, _)| variant == dialect)
                .map(|(_, label)| *label)
                .unwrap_or("American")
        })
        .collect();
    let mut segments = SegmentedControl::new(&labels, Some(selected))
        .fit()
        .on_pick(|ui: &mut Ui, index: usize, _| {
            if let Some(dialect) = DIALECTS.get(index) {
                ui.set_dialect(*dialect);
            }
        });
    for (index, (_, label)) in VARIANTS.iter().enumerate() {
        segments = segments.controls(index, format!("variant-{}", label.to_lowercase()));
    }
    layout::plain_row(
        p,
        "english-row",
        "English",
        vec![layout::description(
            p,
            "Color or colour, favorite or favourite.",
        )],
        segments.build(p.k).key("variant"),
    )
}

fn brazilian_row(ui: &Ui, p: Paint) -> El {
    layout::plain_row(
        p,
        "brazilian-row",
        "Brazilian English rules",
        vec![layout::description(
            p,
            "Catches mistakes Portuguese speakers often make, like \"I have 25 years\" or \"make a question\".",
        )],
        Switch::new(ui.brazilian())
            .label("Brazilian English rules")
            .hide_label()
            .on_toggle(|ui: &mut Ui| ui.set_brazilian(!ui.brazilian()))
            .build(p.k)
            .key("brazilian-switch"),
    )
}

fn model_row(ui: &Ui, p: Paint) -> El {
    let id = ui.saved.model;
    let installed = ui.model_installed(id);
    let dot = match (id, installed) {
        (ModelId::RulesOnly, _) => p.muted(),
        (_, true) => p.success(),
        (_, false) => p.warning(),
    };
    let control = row()
        .key("model-control")
        .gap(8.0)
        .center_y()
        .child(
            el().key("model-dot")
                .w(DOT)
                .h(DOT)
                .radius(DOT / 2.0)
                .fill(dot)
                .a11y_hidden(),
        )
        .child(
            text(id.info().name)
                .key("model-name")
                .font(p.k.ty.ui)
                .color(p.text())
                .truncate(),
        )
        .child(
            Button::new("Change")
                .on_press(|ui: &mut Ui| ui.open_picker())
                .build(p.k)
                .key("model-change"),
        );
    layout::plain_row(
        p,
        "model-row",
        "Grammar model",
        vec![layout::description(p, model_words(ui))],
        control,
    )
}

fn model_words(ui: &Ui) -> String {
    let id = ui.saved.model;
    if id == ModelId::RulesOnly {
        return "Fast built-in checking with no local model.".to_string();
    }
    if !ui.model_installed(id) {
        return "Not downloaded yet. Running rules only.".to_string();
    }
    "Model fixes show as options, never auto-applied.".to_string()
}

fn try_section(ui: &Ui, p: Paint) -> El {
    let input = TextArea::new(&ui.try_edit)
        .rows(1)
        .auto_grow(1, 4)
        .width(None)
        .label("Text to check")
        .placeholder("I have 25 years and the people is happy")
        .on_edit(|ui: &mut Ui| &mut ui.try_edit)
        .build(p.k)
        .key("try-input");
    layout::section(
        p,
        "try",
        "Try",
        vec![layout::stack("try-block", vec![input, result(ui, p)])],
    )
}

fn result(ui: &Ui, p: Paint) -> El {
    let typed = ui.try_edit.text.trim();
    let box_ = col()
        .key("try-result")
        .w_full()
        .min_h(46.0)
        .px(10.0)
        .py(8.0)
        .gap(6.0)
        .radius(p.k.radius.sm)
        .fill(p.k.c.layer_01);
    match &ui.attempt {
        Some(attempt) if attempt.input == typed => {
            if attempt.changes == 0 {
                return box_.child(
                    row()
                        .key("try-clean")
                        .gap(6.0)
                        .center_y()
                        .child(
                            icon(&rune_theme_opencode::icons::CIRCLE_CHECK_BOLD, 13.0)
                                .key("clean-mark")
                                .color(p.success())
                                .a11y_hidden(),
                        )
                        .child(
                            text("Looks good")
                                .key("clean-label")
                                .font(p.k.ty.ui)
                                .color(p.text()),
                        ),
                );
            }
            box_.child(diff_el(
                "fixed",
                &word_diff(&attempt.input, &attempt.fixed),
                p.k.ty.ui.lh(18.0),
                p.text(),
                p.k,
            ))
            .child(
                text(changes(attempt.changes))
                    .key("changes")
                    .font(layout::DESCRIPTION)
                    .color(p.faint()),
            )
        }
        _ if typed.is_empty() => box_.child(
            text("Type a sentence to see what Mend would send back.")
                .key("empty")
                .font(layout::DESCRIPTION)
                .color(p.muted())
                .wrap()
                .a11y_hidden(),
        ),
        _ => box_.child(
            row().key("checking").center_y().child(
                text("Checking")
                    .key("checking-label")
                    .font(layout::DESCRIPTION)
                    .color(p.faint()),
            ),
        ),
    }
}

fn changes(count: usize) -> String {
    match count {
        1 => "1 change".to_string(),
        count => format!("{count} changes"),
    }
}
