use mend_core::builtin_word_counts;
use rune::{El, col, el, row, text};
use rune_kit::{Button, IconButton, IconButtonVariant, TextInput};

use super::Ui;
use super::layout::{self, Paint};

pub fn pane(ui: &Ui, p: Paint) -> El {
    layout::page("dictionary-pane").child(words_section(ui, p))
}

fn words_section(ui: &Ui, p: Paint) -> El {
    let mut rows = Vec::new();
    let mut add = col()
        .key("add-word")
        .w_full()
        .px(layout::ROW_PX)
        .py(12.0)
        .gap(6.0)
        .child(
            row()
                .key("add-row")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    TextInput::new(&ui.word_edit)
                        .label("Word to add")
                        .placeholder("Add a word")
                        .width(None)
                        .on_edit(|ui: &mut Ui| &mut ui.word_edit)
                        .on_submit(|ui: &mut Ui, _| ui.add_word())
                        .build(p.k)
                        .key("word-input")
                        .grow(1.0),
                )
                .child(add_button(p)),
        );
    if let Some(message) = &ui.word_error {
        add = add.child(layout::tinted(p.danger(), message.clone()));
    }
    rows.push(add);
    if ui.words.is_empty() {
        rows.push(layout::plain_row(
            p,
            "words-empty",
            "No words yet",
            vec![layout::description(
                p,
                "Words you add from the popup with A show up here.",
            )],
            el().key("words-empty-none"),
        ));
    } else {
        for (index, word) in ui.words.iter().enumerate() {
            rows.push(layout::plain_row(
                p,
                &format!("word-{index}"),
                word,
                Vec::new(),
                remove_button(p, word),
            ));
        }
    }
    rows.push(layout::setting_row(
        p,
        "built-in",
        &builtin(),
        text(builtin())
            .key("note")
            .font(layout::DESCRIPTION)
            .color(p.faint())
            .wrap()
            .a11y_hidden(),
        Vec::new(),
        el().key("built-in-none"),
    ));
    layout::section(p, "words", "Words", rows)
}

fn builtin() -> String {
    let (tools, abbreviations) = builtin_word_counts();
    format!(
        "Built in: {tools} developer tool {} and {abbreviations} internet {}",
        plural(tools, "name", "names"),
        plural(abbreviations, "abbreviation", "abbreviations")
    )
}

fn plural(count: usize, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}

fn add_button(p: Paint) -> El {
    Button::new("Add")
        .on_press(|ui: &mut Ui| ui.add_word())
        .build(p.k)
        .key("add-word-button")
}

fn remove_button(p: Paint, word: &str) -> El {
    let removed = word.to_string();
    let key = format!("remove-{}", word.replace(' ', "-"));
    IconButton::new(&rune_theme_opencode::icons::CLOSE_SMALL)
        .variant(IconButtonVariant::Ghost)
        .help(format!("Remove {word}"))
        .on_press(move |ui: &mut Ui| ui.remove_word(&removed))
        .build(p.k)
        .key(key)
}
