use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use mend_app::settings::{DownloadState, Pane, PickerView, Ui};
use mend_app::shortcut::Owner;
use mend_core::model::ModelId;
use mend_core::settings::Settings;
use mend_core::{Checker, FixMode, Format};
use rune::{AppSpec, Cx, El};

const WORDS: [&str; 5] = ["Ansible", "Gazebo", "Kubernetes", "Pedrinho", "Tmux"];

const PROBLEMS: [&str; 2] = [
    "The primary selection is unavailable on this desktop",
    "no way to send keys on this desktop: install wtype, or use a desktop with the RemoteDesktop portal",
];

const SAMPLE: &str = "I have 25 years and the people is happy";

const CLEAN: &str = "This looks good to me.";

fn fixture(ui: &mut Ui, dark: bool, pane: Pane, owner: Owner) {
    ui.pane = pane;
    ui.dark = Some(dark);
    ui.owner = owner;
}

fn general(ui: &mut Ui) {
    fixture(ui, true, Pane::General, Owner::Hyprland);
}

fn general_light(ui: &mut Ui) {
    fixture(ui, false, Pane::General, Owner::Hyprland);
}

fn general_problems(ui: &mut Ui) {
    fixture(ui, true, Pane::General, Owner::Hyprland);
    ui.problems = PROBLEMS
        .iter()
        .map(|problem| (*problem).to_string())
        .collect();
}

fn general_problems_light(ui: &mut Ui) {
    fixture(ui, false, Pane::General, Owner::Hyprland);
    ui.problems = PROBLEMS
        .iter()
        .map(|problem| (*problem).to_string())
        .collect();
}

fn writing(ui: &mut Ui) {
    fixture(ui, true, Pane::Writing, Owner::App);
}

fn writing_light(ui: &mut Ui) {
    fixture(ui, false, Pane::Writing, Owner::App);
}

fn writing_try(ui: &mut Ui) {
    fixture(ui, true, Pane::Writing, Owner::App);
    typed(ui, SAMPLE);
}

fn writing_try_light(ui: &mut Ui) {
    fixture(ui, false, Pane::Writing, Owner::App);
    typed(ui, SAMPLE);
}

fn writing_try_clean(ui: &mut Ui) {
    fixture(ui, true, Pane::Writing, Owner::App);
    typed(ui, CLEAN);
}

fn writing_try_clean_light(ui: &mut Ui) {
    fixture(ui, false, Pane::Writing, Owner::App);
    typed(ui, CLEAN);
}

fn picker_models(ui: &mut Ui) {
    ui.saved.model = ModelId::GecT5Small;
    ui.picker.installed_override = Some(vec![ModelId::RulesOnly, ModelId::GecT5Small]);
}

fn writing_picker(ui: &mut Ui) {
    fixture(ui, true, Pane::Writing, Owner::App);
    picker_models(ui);
    ui.open_picker();
}

fn writing_picker_light(ui: &mut Ui) {
    fixture(ui, false, Pane::Writing, Owner::App);
    picker_models(ui);
    ui.open_picker();
}

fn writing_picker_all(ui: &mut Ui) {
    writing_picker(ui);
    ui.show_picker(PickerView::All);
}

fn writing_picker_all_light(ui: &mut Ui) {
    writing_picker_light(ui);
    ui.show_picker(PickerView::All);
}

fn writing_picker_downloading(ui: &mut Ui) {
    fixture(ui, true, Pane::Writing, Owner::App);
    picker_models(ui);
    ui.open_picker();
    ui.picker.download = Some(DownloadState {
        model: ModelId::GecT5SmallFull,
        fraction: Some(0.42),
        bytes_done: 165_675_000,
        bytes_total: 394_264_576,
        cancel: Arc::new(AtomicBool::new(false)),
        events: None,
    });
}

fn typed(ui: &mut Ui, text: &str) {
    ui.try_edit.replace_text(text.to_string());
    ui.asked = text.trim().to_string();
    let mut checker = Checker::with_options(Settings::default().options(ui.words.clone()));
    let fixed = checker.fix(text, Format::Plain, FixMode::FirstSuggestion);
    ui.attempt = Some(mend_app::controller::Attempt {
        input: text.to_string(),
        fixed: fixed.text,
        changes: fixed.applied.len(),
        suggestions: Vec::new(),
    });
}

fn dictionary(ui: &mut Ui) {
    fixture(ui, true, Pane::Dictionary, Owner::App);
    ui.words = WORDS.iter().map(|word| (*word).to_string()).collect();
}

fn dictionary_light(ui: &mut Ui) {
    fixture(ui, false, Pane::Dictionary, Owner::App);
    ui.words = WORDS.iter().map(|word| (*word).to_string()).collect();
}

fn dictionary_empty(ui: &mut Ui) {
    fixture(ui, true, Pane::Dictionary, Owner::App);
    ui.words = Vec::new();
}

fn dictionary_empty_light(ui: &mut Ui) {
    fixture(ui, false, Pane::Dictionary, Owner::App);
    ui.words = Vec::new();
}

fn about(ui: &mut Ui) {
    fixture(ui, true, Pane::About, Owner::App);
}

fn about_light(ui: &mut Ui) {
    fixture(ui, false, Pane::About, Owner::App);
}

fn view(ui: &Ui, cx: &mut Cx<Ui>) -> El {
    mend_app::settings::view(ui, cx)
}

type Scene = (&'static str, fn(&mut Ui));

fn main() {
    let scenes: &[Scene] = &[
        ("general", general),
        ("general-light", general_light),
        ("general-problems", general_problems),
        ("general-problems-light", general_problems_light),
        ("writing", writing),
        ("writing-light", writing_light),
        ("writing-try", writing_try),
        ("writing-try-light", writing_try_light),
        ("writing-try-clean", writing_try_clean),
        ("writing-try-clean-light", writing_try_clean_light),
        ("writing-picker", writing_picker),
        ("writing-picker-light", writing_picker_light),
        ("writing-picker-all", writing_picker_all),
        ("writing-picker-all-light", writing_picker_all_light),
        ("writing-picker-downloading", writing_picker_downloading),
        ("dictionary", dictionary),
        ("dictionary-light", dictionary_light),
        ("dictionary-empty", dictionary_empty),
        ("dictionary-empty-light", dictionary_empty_light),
        ("about", about),
        ("about-light", about_light),
    ];
    rune::run(AppSpec {
        scenes,
        view,
        ..mend_app::settings::spec()
    });
}
