use mend_core::builtin_word_counts;
use rune::{El, col, el, row};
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
        add = add.child(layout::error_text(p.danger(), message.clone()));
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
    layout::section(p, "words", "Words", rows)
        .child(layout::description(p, builtin()).mx(layout::ROW_PX))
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

#[cfg(test)]
mod tests {
    use crate::settings::{Pane, Ui, view};
    use rune::{Env, Runtime};

    fn frame(dark: bool, words: Vec<String>) -> Runtime<Ui> {
        let mut state = Ui::detached();
        state.pane = Pane::Dictionary;
        state.dark = Some(dark);
        state.words = words;
        let mut rt = Runtime::new(
            state,
            view,
            (860.0, 620.0),
            Env {
                system_dark: dark,
                scale: 1.0,
            },
        );
        rt.frame(0.0);
        rt
    }

    #[test]
    fn the_built_in_counts_are_a_footnote_under_the_card() {
        let rt = frame(true, vec!["Gazebo".to_string()]);
        let elements = rt.elements();
        let card = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("card") && e.path.contains("words"))
            .expect("the words card paints");
        let note = elements
            .iter()
            .find(|e| {
                e.text
                    .as_deref()
                    .is_some_and(|text| text.starts_with("Built in:"))
            })
            .expect("the built in counts paint");
        assert!(
            !note.path.starts_with(card.path.as_str()),
            "the note is not a word row: {} in {}",
            note.path,
            card.path
        );
        assert!(
            note.rect[1] >= card.rect[1] + card.rect[3],
            "it sits under the card: {} vs {}",
            note.rect[1],
            card.rect[1] + card.rect[3]
        );
    }

    #[test]
    fn a_very_long_word_is_cut_instead_of_running_over_the_row() {
        let word = "kubernetes-operator-controller-manager-webhook-configuration".repeat(4);
        let rt = frame(true, vec![word]);
        let label = rt
            .elements()
            .into_iter()
            .find(|e| e.path.ends_with("word-0/copy/label"))
            .expect("the word itself paints");
        let [text_w, _] = label.text_size.expect("the word has its own size");
        assert!(label.truncate, "the word is cut, not drawn past its row");
        assert!(
            text_w <= label.rect[2] + 1.0,
            "the word fits inside its box: {text_w} in {}",
            label.rect[2]
        );
        let remove = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("remove-"))
            })
            .expect("the remove button paints");
        assert!(
            label.rect[0] + text_w <= remove.rect[0],
            "the word stops before the remove button: {} in {}",
            label.rect[0] + text_w,
            remove.rect[0]
        );
    }

    #[test]
    fn a_failed_add_is_announced_to_a_screen_reader() {
        let message = "add one word at a time, without spaces";
        let mut rt = frame(true, vec!["Gazebo".to_string()]);
        rt.update(|ui, _| ui.word_error = Some(message.to_string()));
        rt.frame(0.0);
        let error = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("error"))
            .expect("the message paints");
        assert_eq!(error.role, "alert");
        let tree = rt.accessibility_json().to_string();
        assert!(
            tree.contains(message),
            "the message reaches the a11y tree: {tree}"
        );
    }
}
