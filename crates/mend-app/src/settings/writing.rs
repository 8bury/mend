use rune::{Color, El, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, SegmentedControl, Switch, TextArea, TextInput};

use super::Ui;
use super::layout::{self, Paint};
use crate::popup::view::diff_el;
use crate::popup::word_diff;
use mend_core::model::{ModelId, Sensitivity};
use mend_core::settings::DIALECTS;
use mend_core::{Dialect, Tone};

const DOT: f32 = 8.0;
const TRY_MAX: usize = 240;
const OLLAMA_URL: &str = "http://127.0.0.1:11434/v1";
const LLAMA_SERVER_URL: &str = "http://127.0.0.1:8080/v1";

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

const SENSITIVITIES: [(Sensitivity, &str, &str); 3] = [
    (
        Sensitivity::Relaxed,
        "Relaxed",
        "Fewer suggestions and faster checks on clean writing.",
    ),
    (
        Sensitivity::Balanced,
        "Balanced",
        "Good balance of accuracy, speed, and low false alarms.",
    ),
    (
        Sensitivity::Careful,
        "Careful",
        "Checks more sentences closely to catch subtle mistakes.",
    ),
];

pub fn pane(ui: &Ui, p: Paint) -> El {
    layout::page("writing-pane")
        .child(checking_section(ui, p))
        .child(packs_section(ui, p))
        .child(try_section(ui, p))
}

fn checking_section(ui: &Ui, p: Paint) -> El {
    let mut rows = vec![tone_row(ui, p), english_row(ui, p), model_row(ui, p)];
    if ui.saved.model.info().has_gate {
        rows.push(sensitivity_row(ui, p));
    }
    if ui.saved.model == ModelId::LocalLlm {
        rows.push(local_llm_row(ui, p));
    }
    layout::section(p, "checking", "Checking", rows)
}

fn packs_section(ui: &Ui, p: Paint) -> El {
    layout::section(p, "packs", "Additional packs", vec![brazilian_row(ui, p)])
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
        "Brazilian English",
        vec![layout::description(
            p,
            "Catches mistakes Portuguese speakers often make, like \"I have 25 years\" or \"make a question\".",
        )],
        Switch::new(ui.brazilian())
            .label("Brazilian English pack")
            .hide_label()
            .on_toggle(|ui: &mut Ui| ui.set_brazilian(!ui.brazilian()))
            .build(p.k)
            .key("brazilian-switch"),
    )
}

fn model_row(ui: &Ui, p: Paint) -> El {
    let id = ui.saved.model;
    let off = id == ModelId::RulesOnly;
    let dot = model_dot(p, id, ui.model_installed(id), ui.model_error.is_some());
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
            text(if off { "None" } else { id.info().name })
                .key("model-name")
                .font(p.k.ty.ui)
                .color(if off { p.muted() } else { p.text() })
                .truncate(),
        )
        .child(
            Button::new(if off { "Choose" } else { "Change" })
                .on_press(|ui: &mut Ui| ui.open_picker())
                .build(p.k)
                .key("model-change"),
        );
    let mut lines = vec![layout::description(p, model_words(ui))];
    if let Some(error) = &ui.model_error {
        lines.push(layout::error_text(p.danger(), load_error_words(error)));
    }
    layout::plain_row(p, "model-row", "Grammar model", lines, control)
}

fn sensitivity_row(ui: &Ui, p: Paint) -> El {
    let selected = SENSITIVITIES
        .iter()
        .position(|(level, ..)| *level == ui.sensitivity())
        .unwrap_or(1);
    let labels: Vec<&str> = SENSITIVITIES.iter().map(|(_, label, _)| *label).collect();
    let description = SENSITIVITIES[selected].2;
    let mut segments = SegmentedControl::new(&labels, Some(selected))
        .fit()
        .on_pick(|ui: &mut Ui, index: usize, _| {
            if let Some((level, ..)) = SENSITIVITIES.get(index) {
                ui.set_sensitivity(*level);
            }
        });
    for (index, (_, label, _)) in SENSITIVITIES.iter().enumerate() {
        segments = segments.controls(index, format!("sensitivity-{}", label.to_lowercase()));
    }
    layout::plain_row(
        p,
        "sensitivity-row",
        "Model sensitivity",
        vec![layout::description(p, description)],
        segments.build(p.k).key("sensitivity"),
    )
}

fn model_dot(p: Paint, id: ModelId, installed: bool, failed: bool) -> Color {
    if id == ModelId::RulesOnly {
        return p.muted();
    }
    if failed || !installed {
        return p.warning();
    }
    p.success()
}

pub fn model_failure(id: ModelId, installed: bool) -> Option<String> {
    if id == ModelId::RulesOnly || !installed {
        return None;
    }
    mend_core::model::load_error()
}

fn load_error_words(message: &str) -> String {
    match message.split_once(" is unavailable: ") {
        Some((_, reason)) => format!("The model could not be loaded: {reason}."),
        None => message.to_string(),
    }
}

fn local_llm_row(ui: &Ui, p: Paint) -> El {
    let presets = row()
        .key("llm-presets")
        .gap(6.0)
        .center_y()
        .child(
            text("Presets:")
                .key("llm-presets-label")
                .font(layout::DESCRIPTION)
                .color(p.muted()),
        )
        .child(
            Button::new("Ollama")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(|ui: &mut Ui| ui.apply_llm_preset(OLLAMA_URL))
                .build(p.k)
                .key("llm-preset-ollama"),
        )
        .child(
            Button::new("llama-server")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(|ui: &mut Ui| ui.apply_llm_preset(LLAMA_SERVER_URL))
                .build(p.k)
                .key("llm-preset-llama"),
        );
    let inputs = row()
        .key("llm-inputs")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            TextInput::new(&ui.llm_url_edit)
                .label("Local server URL")
                .placeholder(OLLAMA_URL)
                .width(None)
                .on_edit(|ui: &mut Ui| &mut ui.llm_url_edit)
                .on_submit(|ui: &mut Ui, _| ui.save_llm())
                .build(p.k)
                .key("llm-url-input")
                .grow(1.4),
        )
        .child(
            TextInput::new(&ui.llm_model_edit)
                .label("Local model name")
                .placeholder(mend_core::llm::DEFAULT_MODEL)
                .width(None)
                .on_edit(|ui: &mut Ui| &mut ui.llm_model_edit)
                .on_submit(|ui: &mut Ui, _| ui.save_llm())
                .build(p.k)
                .key("llm-model-input")
                .grow(1.0),
        )
        .child(
            Button::new("Save")
                .on_press(|ui: &mut Ui| ui.save_llm())
                .build(p.k)
                .key("llm-save"),
        );
    let mut block = col()
        .key("local-llm-row")
        .w_full()
        .px(layout::ROW_PX)
        .py(12.0)
        .gap(8.0)
        .child(
            row()
                .key("llm-head")
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    text("Local LLM server")
                        .key("llm-title")
                        .font(p.k.ty.ui_medium)
                        .color(p.text()),
                )
                .child(presets),
        )
        .child(inputs)
        .child(layout::description(
            p,
            "Stays on this machine (127.0.0.1 or localhost only). Works with Ollama or llama-server.",
        ));
    if let Some(error) = &ui.llm_error {
        block = block.child(layout::error_text(p.danger(), error.clone()));
    }
    block
}

fn model_words(ui: &Ui) -> String {
    let id = ui.saved.model;
    if id == ModelId::RulesOnly {
        return "Optional. Adds smarter suggestions on top of the built-in rules.".to_string();
    }
    if id == ModelId::LocalLlm {
        return "Connects to your local Ollama or llama-server. Fixes never auto-apply."
            .to_string();
    }
    if !ui.model_installed(id) {
        return "Not downloaded yet. Running rules only.".to_string();
    }
    match id {
        ModelId::MendV1Base => {
            "Custom Mend model for everyday chat and Brazilian English. Fixes never auto-apply."
                .to_string()
        }
        ModelId::MendV1Small => {
            "Fast, lightweight custom Mend model. Fixes never auto-apply.".to_string()
        }
        ModelId::DistilbertMlm => {
            "Catches homophones and wrong-word swaps like died/dyed locally.".to_string()
        }
        ModelId::CoeditBase | ModelId::CoeditLarge => {
            "Catches grammar and nuanced phrasing locally. Never auto-applied.".to_string()
        }
        _ => "Model fixes show as options, never auto-applied.".to_string(),
    }
}

fn try_section(ui: &Ui, p: Paint) -> El {
    let input = TextArea::new(&ui.try_edit)
        .rows(1)
        .auto_grow(1, 4)
        .width(None)
        .label("Text to check")
        .placeholder("I have 25 years and the people is happy")
        .on_edit(|ui: &mut Ui| &mut ui.try_edit)
        .on_change(|ui: &mut Ui, _: &mut Tx| {
            if let Some(kept) = capped(&ui.try_edit.text) {
                ui.try_edit.replace_text(kept);
            }
        })
        .build(p.k)
        .key("try-input");
    let mut block = vec![input];
    if ui.try_edit.text.chars().count() >= TRY_MAX {
        block.push(layout::description(
            p,
            format!("The card checks {TRY_MAX} characters at a time."),
        ));
    }
    block.push(result(ui, p));
    layout::section(p, "try", "Try", vec![layout::stack("try-block", block)])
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
        .fill(p.k.c.bg_base)
        .border(p.hair, p.k.c.border_weak);
    match &ui.attempt {
        Some(attempt) if attempt.input == typed => {
            if attempt.changes == 0 && attempt.suggestions.is_empty() {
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
            let mut out = box_;
            if attempt.changes > 0 {
                out = out
                    .child(diff_el(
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
                    );
            }
            if !attempt.suggestions.is_empty() {
                let heading = if attempt.changes > 0 {
                    "Also suggested in popup:"
                } else {
                    "Suggested in popup:"
                };
                out = out.child(
                    text(heading)
                        .key("suggestions-heading")
                        .font(layout::DESCRIPTION)
                        .color(p.faint()),
                );
                for (index, item) in attempt.suggestions.iter().enumerate() {
                    out = out.child(
                        text(item.clone())
                            .key(format!("suggestion-{index}"))
                            .font(p.k.ty.ui)
                            .color(p.text())
                            .wrap(),
                    );
                }
            }
            out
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

fn capped(text: &str) -> Option<String> {
    let over = text.chars().count() > TRY_MAX;
    over.then(|| text.chars().take(TRY_MAX).collect())
}

fn changes(count: usize) -> String {
    match count {
        1 => "1 change".to_string(),
        count => format!("{count} changes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Pane, Ui, view};
    use rune::{Env, Runtime};

    fn frame() -> Runtime<Ui> {
        let mut state = Ui::detached();
        state.pane = Pane::Writing;
        state.dark = Some(true);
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
        rt
    }

    fn hint(rt: &Runtime<Ui>) -> Option<String> {
        rt.elements()
            .into_iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("description"))
            })
            .filter_map(|e| e.text)
            .find(|text| text.starts_with("The card checks"))
    }

    #[test]
    fn the_try_input_takes_one_or_two_sentences_and_says_so() {
        let mut rt = frame();
        assert_eq!(hint(&rt), None, "a short text says nothing");
        assert_eq!(
            capped(&"word ".repeat(40)),
            None,
            "a sentence or two is left alone"
        );
        let kept = capped(&"word ".repeat(100)).expect("a paragraph is cut to the cap");
        assert_eq!(kept.chars().count(), TRY_MAX);
        rt.update(|ui, _| ui.try_edit.replace_text(kept));
        rt.frame(0.0);
        assert!(hint(&rt).is_some(), "the card says why it stopped");
    }

    #[test]
    fn only_an_installed_model_can_report_a_load_failure() {
        assert_eq!(model_failure(ModelId::RulesOnly, true), None);
        assert_eq!(
            model_failure(ModelId::GecT5Small, false),
            None,
            "a model that was never downloaded has no load failure"
        );
        assert_eq!(
            model_failure(ModelId::GecT5Small, true),
            mend_core::model::load_error()
        );
    }

    #[test]
    fn a_model_that_failed_to_load_says_why_under_its_row() {
        let mut state = Ui::detached();
        state.pane = Pane::Writing;
        state.dark = Some(true);
        state.model_error = Some(
            "the grammar model in /home/user/.local/share/mend/models/gec-t5-small-fp32 is unavailable: encoder.onnx could not be found"
                .to_string(),
        );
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
        let error = rt
            .elements()
            .into_iter()
            .filter(|e| e.path.contains("model-row") && e.role == "alert")
            .find_map(|e| e.text)
            .expect("the row says why the model is not used");
        assert!(error.contains("encoder.onnx could not be found"), "{error}");
        assert!(
            !error.contains("/home/user"),
            "the folder path stays out of the row: {error}"
        );
        assert!(
            rt.find("model-row/copy/description").is_some(),
            "the usual line stays above it"
        );
    }

    #[test]
    fn a_model_that_failed_to_load_shows_no_in_use_dot() {
        let p = Paint::new(true, 1.0);
        assert_eq!(
            model_dot(p, ModelId::GecT5Small, true, false),
            p.success(),
            "a model that is loaded and in use keeps the green dot"
        );
        assert_eq!(
            model_dot(p, ModelId::GecT5Small, true, true),
            p.warning(),
            "a model that failed to load is not in use"
        );
        assert_eq!(model_dot(p, ModelId::GecT5Small, false, false), p.warning());
        assert_eq!(model_dot(p, ModelId::RulesOnly, true, true), p.muted());
    }

    #[test]
    fn a_load_error_keeps_wording_it_does_not_understand() {
        assert_eq!(
            load_error_words(
                "the grammar model in /m is unavailable: tokenizer.json could not be found"
            ),
            "The model could not be loaded: tokenizer.json could not be found."
        );
        assert_eq!(
            load_error_words("onnx runtime refused the model"),
            "onnx runtime refused the model"
        );
    }

    #[test]
    fn local_llm_controls_appear_only_when_selected_and_validate_loopback() {
        let rt = frame();
        assert!(rt.find("local-llm-row").is_none());
        let mut rt = frame();
        rt.update(|ui, _| ui.saved.model = ModelId::LocalLlm);
        rt.frame(1.0);
        assert!(rt.find("local-llm-row").is_some());
        assert!(rt.find("llm-url-input").is_some());
        assert!(rt.find("llm-model-input").is_some());
        assert!(rt.find("llm-preset-ollama").is_some());
        assert!(rt.find("llm-preset-llama").is_some());
        rt.update(|ui, _| {
            ui.llm_url_edit
                .replace_text("https://api.example.com/v1".to_string());
            ui.save_llm();
        });
        rt.frame(2.0);
        assert!(rt.state.llm_error.is_some());
        assert_eq!(rt.state.saved.llm_url, None);
        rt.update(|ui, _| ui.apply_llm_preset(LLAMA_SERVER_URL));
        rt.frame(3.0);
        assert_eq!(rt.state.llm_error, None);
        assert_eq!(rt.state.saved.llm_url.as_deref(), Some(LLAMA_SERVER_URL));
        assert_eq!(
            rt.state.saved.llm_model.as_deref(),
            Some(mend_core::llm::DEFAULT_MODEL)
        );
    }

    #[test]
    fn sensitivity_controls_appear_only_for_gated_models_and_save() {
        let mut rt = frame();
        assert!(rt.find("sensitivity-row").is_some());
        rt.update(|ui, _| ui.set_sensitivity(Sensitivity::Relaxed));
        rt.frame(1.0);
        assert_eq!(rt.state.saved.sensitivity, Sensitivity::Relaxed);
        assert_eq!(
            rt.state.store().settings().sensitivity,
            Sensitivity::Relaxed
        );

        rt.update(|ui, _| ui.saved.model = ModelId::GecT5Small);
        rt.frame(2.0);
        assert!(rt.find("sensitivity-row").is_none());

        rt.update(|ui, _| ui.saved.model = ModelId::MendV1Small);
        rt.frame(3.0);
        assert!(rt.find("sensitivity-row").is_some());
    }
}
