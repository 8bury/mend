use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;

use mend_core::model::{ModelId, ModelInfo};
use rune::{Color, El, ScrollSpec, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Progress, ScrollBar,
};

use super::Ui;
use super::layout::{self, Paint};

pub const SHEET_W: f32 = 720.0;
const PAD: f32 = 24.0;
const HEADER_H: f32 = 56.0;
const LABEL_W: f32 = 104.0;
const COLUMNS: usize = 3;
const COL_W: f32 = 180.0;
const HEAD_H: f32 = 88.0;
const ROW_H: f32 = 40.0;
const ACTION_H: f32 = 52.0;
const CELL_PX: f32 = 14.0;
const LIST_H: f32 = 480.0;
const FADE: f32 = 16.0;
const DOT: f32 = 8.0;
const DIM_DARK: f32 = 0.68;
const DIM_LIGHT: f32 = 0.28;
const PERCENT: f32 = 100.0;
const NOTE: &str =
    "Built-in rules always run. A model adds suggestions on top and never auto-applies.";

const GROUPS: [(&str, &str, &[ModelId]); 3] = [
    (
        "mend",
        "Mend models",
        &[ModelId::MendV1Base, ModelId::MendV1Small],
    ),
    (
        "other",
        "Other local models",
        &[
            ModelId::GecT5Small,
            ModelId::CoeditBase,
            ModelId::CoeditLarge,
            ModelId::GecT5SmallFull,
            ModelId::DistilbertMlm,
        ],
    ),
    ("server", "Local server", &[ModelId::LocalLlm]),
];

pub enum DownloadEvent {
    Progress(u64, u64),
    Done,
    Failed(String),
    Cancelled,
}

pub struct DownloadState {
    pub model: ModelId,
    pub fraction: Option<f32>,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub cancel: Arc<AtomicBool>,
    pub events: Option<Receiver<DownloadEvent>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Compare,
    All,
}

#[derive(Default)]
pub struct PickerState {
    pub open: bool,
    pub view: View,
    pub pinned: Option<ModelId>,
    pub armed_delete: Option<ModelId>,
    pub error: Option<String>,
    pub installed_override: Option<Vec<ModelId>>,
    pub download: Option<DownloadState>,
}

pub fn installed(ui: &Ui, id: ModelId) -> bool {
    match &ui.picker.installed_override {
        Some(list) => list.contains(&id),
        None => id.is_installed(),
    }
}

pub fn models() -> impl Iterator<Item = ModelId> {
    GROUPS.iter().flat_map(|(_, _, ids)| ids.iter().copied())
}

fn columns(pinned: Option<ModelId>, downloading: Option<ModelId>) -> Vec<ModelId> {
    let pinned = pinned.filter(|id| models().any(|model| model == *id));
    let mut shown: Vec<ModelId> = pinned
        .into_iter()
        .chain(models().filter(|id| Some(*id) != pinned))
        .take(COLUMNS)
        .collect();
    if let Some(id) = downloading.filter(|id| !shown.contains(id)) {
        shown.pop();
        shown.push(id);
    }
    shown
}

fn active(ui: &Ui, id: ModelId) -> bool {
    ui.saved.model == id && installed(ui, id)
}

#[derive(Clone, Copy)]
enum Measure {
    Speed,
    Catches,
    Size,
}

impl Measure {
    const ALL: [Measure; 3] = [Measure::Speed, Measure::Catches, Measure::Size];

    fn key(self) -> &'static str {
        match self {
            Measure::Speed => "speed",
            Measure::Catches => "catches",
            Measure::Size => "size",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Measure::Speed => "Speed",
            Measure::Catches => "Best at",
            Measure::Size => "Download",
        }
    }

    fn value(self, info: &ModelInfo) -> String {
        match self {
            Measure::Speed => info.wait_label.to_string(),
            Measure::Catches => info.coverage_label.to_string(),
            Measure::Size => size_label(info),
        }
    }
}

fn size_label(info: &ModelInfo) -> String {
    match (info.id, info.size_mb) {
        (ModelId::LocalLlm, _) => "Your server".to_string(),
        (_, 0) => "Built-in".to_string(),
        (_, size) => format!("{size} MB"),
    }
}

pub fn overlays(ui: &Ui, p: Paint) -> Vec<El> {
    if ui.picker.open {
        vec![backdrop(p), modal(ui, p)]
    } else {
        Vec::new()
    }
}

fn backdrop(p: Paint) -> El {
    let dim = if p.k.dark { DIM_DARK } else { DIM_LIGHT };
    el().key("picker-backdrop")
        .role("none")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(Color::BLACK.alpha(dim))
        .a11y_hidden()
}

pub fn modal(ui: &Ui, p: Paint) -> El {
    col()
        .key("picker-layer")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .padding(16.0)
        .center()
        .child(sheet(ui, p))
}

fn sheet(ui: &Ui, p: Paint) -> El {
    let title = match ui.picker.view {
        View::Compare => "Grammar model",
        View::All => "All grammar models",
    };
    let mut body = col()
        .key("picker")
        .role("dialog")
        .label(title)
        .w_full()
        .max_w(SHEET_W)
        .min_w(0.0)
        .radius(p.k.radius.lg)
        .fill(p.k.c.bg_base)
        .border(p.hair, p.k.c.border_weak)
        .padding(p.hair)
        .clip_soft(0.0);
    for shadow in &p.k.elevation.raised {
        body = body.box_shadow(*shadow);
    }
    body = body.child(header(ui, p, title));
    if let Some(message) = &ui.picker.error {
        body = body.child(error(p, message));
    }
    body = match ui.picker.view {
        View::Compare => body.child(compare(ui, p)),
        View::All => body
            .h(LIST_H)
            .shrink()
            .min_h(0.0)
            .child(scroll_body(p, list(ui, p))),
    };
    body.modal(true, |ui: &mut Ui| ui.close_picker())
}

fn header(ui: &Ui, p: Paint, title: &str) -> El {
    let mut header = row()
        .key("picker-header")
        .w_full()
        .h(HEADER_H)
        .pr(12.0)
        .gap(8.0)
        .center_y();
    header = match ui.picker.view {
        View::Compare => header.pl(PAD),
        View::All => header.pl(12.0).child(
            IconButton::new(&rune_theme_opencode::icons::CHEVRON_LEFT)
                .variant(IconButtonVariant::Ghost)
                .label("Back")
                .on_press(|ui: &mut Ui| ui.show_picker(View::Compare))
                .build(p.k)
                .key("picker-back"),
        ),
    };
    header
        .child(
            text(title.to_string())
                .key("title")
                .role("heading")
                .level(2)
                .font(p.title())
                .color(p.text())
                .grow(1.0),
        )
        .child(
            IconButton::new(p.k.glyph.close)
                .variant(IconButtonVariant::Ghost)
                .label("Close")
                .on_press(|ui: &mut Ui| ui.close_picker())
                .build(p.k)
                .key("picker-close"),
        )
}

fn scroll_body(p: Paint, content: El) -> El {
    col()
        .key("picker-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(FADE)
        .scroll_margin(FADE)
        .child(content)
        .scroll_bar(p.k)
        .grow(1.0)
        .shrink()
        .min_h(0.0)
}

fn compare(ui: &Ui, p: Paint) -> El {
    let downloading = ui.picker.download.as_ref().map(|download| download.model);
    let shown = columns(ui.picker.pinned, downloading);
    let mut labels = col()
        .key("picker-labels")
        .w(LABEL_W)
        .child(el().key("head").h(HEAD_H));
    for measure in Measure::ALL {
        labels = labels.child(cell(
            p,
            measure.key(),
            ROW_H,
            text(measure.label())
                .key("label")
                .font(p.k.ty.ui)
                .color(p.muted()),
        ));
    }
    labels = labels.child(cell(p, "action", ACTION_H, el()));
    let mut table = row().key("picker-table").w_full().px(PAD).child(labels);
    for id in &shown {
        table = table.child(compare_column(ui, p, *id));
    }
    let mut view = col()
        .key("picker-compare")
        .w_full()
        .child(
            row()
                .key("picker-note")
                .w_full()
                .px(PAD)
                .pb(8.0)
                .child(layout::description(p, NOTE)),
        )
        .child(table);
    let rest = models().count().saturating_sub(shown.len());
    if rest > 0 {
        view = view.child(more(p, rest));
    } else {
        view = view.child(el().key("end").h(16.0));
    }
    view
}

fn compare_column(ui: &Ui, p: Paint, id: ModelId) -> El {
    let info = id.info();
    let eyebrow = if info.recommended { "Recommended" } else { "" };
    let head = col()
        .key("head")
        .w_full()
        .h(HEAD_H)
        .px(CELL_PX)
        .pt(12.0)
        .gap(3.0)
        .child(
            text(eyebrow)
                .key("eyebrow")
                .font(p.k.ty.small_medium)
                .color(p.k.c.text_accent),
        )
        .child(
            text(info.name)
                .key("name")
                .font(p.k.ty.ui_medium)
                .color(p.text())
                .truncate(),
        )
        .child(
            text(info.subtitle)
                .key("subtitle")
                .font(layout::DESCRIPTION)
                .color(p.muted())
                .wrap(),
        );
    let mut column = col()
        .key(format!("picker-col-{}", info.key))
        .role("group")
        .label(info.name)
        .w(COL_W)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .radius(p.k.radius.md)
        .child(head);
    if active(ui, id) {
        column = column.fill(active_fill(p));
    }
    for measure in Measure::ALL {
        column = column.child(cell(
            p,
            measure.key(),
            ROW_H,
            text(measure.value(info))
                .key(format!("value-{}", measure.key()))
                .font(p.k.ty.ui)
                .color(p.muted())
                .truncate(),
        ));
    }
    column.child(cell(p, "action", ACTION_H, action(ui, p, id)))
}

fn cell(p: Paint, key: &str, height: f32, content: El) -> El {
    col()
        .key(key.to_string())
        .w_full()
        .h(height)
        .child(rule(p, "rule"))
        .child(
            row()
                .key("cell")
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .center_y()
                .px(CELL_PX)
                .child(content),
        )
}

fn more(p: Paint, count: usize) -> El {
    let label = if count == 1 {
        "1 more model".to_string()
    } else {
        format!("{count} more models")
    };
    let c = &p.k.c;
    row()
        .key("picker-more-row")
        .w_full()
        .px(PAD - 12.0)
        .pt(4.0)
        .pb(12.0)
        .child(
            row()
                .key("picker-more")
                .role("button")
                .label(label.clone())
                .h(40.0)
                .px(12.0)
                .gap(8.0)
                .grow(1.0)
                .center_y()
                .radius(p.k.radius.md)
                .hover(c.hover)
                .press(c.pressed)
                .on_press(|ui: &mut Ui| ui.show_picker(View::All))
                .child(
                    text(label)
                        .key("label")
                        .font(p.k.ty.ui)
                        .color(p.muted())
                        .grow(1.0),
                )
                .child(
                    rune::icon(&rune_theme_opencode::icons::CHEVRON_RIGHT, 16.0)
                        .color(c.icon_muted),
                ),
        )
}

fn list(ui: &Ui, p: Paint) -> El {
    let mut body = col().key("picker-all").w_full().px(PAD - CELL_PX).pb(16.0);
    for (index, (key, heading, ids)) in GROUPS.iter().enumerate() {
        let mut group = col()
            .key(format!("group-{key}"))
            .role("list")
            .label(*heading)
            .w_full()
            .child(
                text(*heading)
                    .key("heading")
                    .font(p.k.ty.small_medium)
                    .color(p.faint())
                    .px(CELL_PX)
                    .pt(if index == 0 { 4.0 } else { 20.0 })
                    .pb(4.0),
            );
        for (position, id) in ids.iter().enumerate() {
            if position > 0 {
                group = group.child(
                    row()
                        .key(format!("rule{position}"))
                        .w_full()
                        .px(CELL_PX)
                        .child(rule(p, "line")),
                );
            }
            group = group.child(list_row(ui, p, *id));
        }
        body = body.child(group);
    }
    body
}

fn list_row(ui: &Ui, p: Paint, id: ModelId) -> El {
    let info = id.info();
    let mut title = row().key("title").gap(8.0).center_y().child(
        text(info.name)
            .key("name")
            .font(p.k.ty.ui_medium)
            .color(p.text()),
    );
    if info.recommended {
        title = title.child(
            text("Recommended")
                .key("recommended")
                .font(p.k.ty.small_medium)
                .color(p.k.c.text_accent),
        );
    }
    let facts = format!(
        "{} · {} · {}",
        info.wait_label,
        size_label(info),
        info.license
    );
    let copy = col()
        .key("copy")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(title)
        .child(
            text(format!("{} · {}", info.subtitle, info.coverage_label))
                .key("subtitle")
                .font(layout::DESCRIPTION)
                .color(p.muted())
                .wrap(),
        )
        .child(
            text(facts)
                .key("facts")
                .font(layout::DESCRIPTION)
                .color(p.faint())
                .wrap(),
        );
    let mut line = row()
        .key(format!("picker-row-{}", info.key))
        .role("group")
        .label(info.name)
        .w_full()
        .px(CELL_PX)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .radius(p.k.radius.md)
        .child(copy)
        .child(
            row()
                .key("slot")
                .w(176.0)
                .justify_end()
                .child(action(ui, p, id)),
        );
    if active(ui, id) {
        line = line.fill(active_fill(p));
    }
    line
}

fn active_fill(p: Paint) -> Color {
    if p.k.dark {
        p.k.c.layer_01
    } else {
        p.k.c.layer_02
    }
}

fn action(ui: &Ui, p: Paint, id: ModelId) -> El {
    let is_installed = installed(ui, id);
    if active(ui, id) {
        in_use(p)
    } else if let Some(download) = ui
        .picker
        .download
        .as_ref()
        .filter(|download| download.model == id)
    {
        downloading(p, download)
    } else if is_installed {
        installed_actions(ui, p, id)
    } else {
        download_button(p, id, ui.picker.download.is_some())
    }
}

fn in_use(p: Paint) -> El {
    row()
        .key("in-use")
        .gap(6.0)
        .center_y()
        .child(
            el().key("dot")
                .w(DOT)
                .h(DOT)
                .radius(DOT / 2.0)
                .fill(p.success())
                .a11y_hidden(),
        )
        .child(
            text("In use")
                .key("label")
                .font(p.k.ty.ui_medium)
                .color(p.success()),
        )
        .child(
            Button::new("Turn off")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Mini)
                .on_press(|ui: &mut Ui| ui.select_model(ModelId::RulesOnly))
                .build(p.k)
                .key("turn-off-model"),
        )
}

fn downloading(p: Paint, download: &DownloadState) -> El {
    let percent = (download.fraction.unwrap_or(0.0) * PERCENT)
        .round()
        .clamp(0.0, PERCENT);
    col()
        .key("downloading")
        .w_full()
        .gap(5.0)
        .child(Progress::new(download.fraction).build(p.k).key("progress"))
        .child(
            row()
                .key("progress-row")
                .w_full()
                .gap(6.0)
                .center_y()
                .justify_between()
                .child(
                    text(format!("{percent:.0}%"))
                        .key("percent")
                        .font(layout::DESCRIPTION)
                        .color(p.muted()),
                )
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Mini)
                        .on_press(|ui: &mut Ui| ui.cancel_download())
                        .build(p.k)
                        .key("cancel-download"),
                ),
        )
}

fn installed_actions(ui: &Ui, p: Paint, id: ModelId) -> El {
    let info = id.info();
    if ui.picker.armed_delete == Some(id) {
        return row()
            .key("confirm-delete")
            .gap(6.0)
            .center_y()
            .child(
                Button::new("Delete?")
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .on_press(move |ui: &mut Ui| ui.delete_model(id))
                    .build(p.k)
                    .key(format!("confirm-{}-delete", info.key)),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(|ui: &mut Ui| ui.disarm_delete())
                    .build(p.k)
                    .key(format!("cancel-{}-delete", info.key)),
            );
    }
    let mut actions = row().key("installed").gap(6.0).center_y().child(
        Button::new("Use")
            .control_size(ControlSize::Small)
            .on_press(move |ui: &mut Ui| ui.select_model(id))
            .build(p.k)
            .key(format!("use-{}", info.key)),
    );
    if info.dir_name.is_some() {
        actions = actions.child(
            IconButton::new(&rune_theme_opencode::icons::TRASH)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Delete")
                .on_press(move |ui: &mut Ui| ui.arm_delete(id))
                .build(p.k)
                .key(format!("delete-{}", info.key)),
        );
    }
    actions
}

fn download_button(p: Paint, id: ModelId, busy: bool) -> El {
    let info = id.info();
    Button::new("Download")
        .control_size(ControlSize::Small)
        .disabled(busy)
        .on_press(move |ui: &mut Ui| ui.start_download(id))
        .build(p.k)
        .key(format!("download-{}", info.key))
}

fn error(p: Paint, message: &str) -> El {
    row().key("picker-error").w_full().px(PAD).pb(12.0).child(
        row()
            .key("panel")
            .w_full()
            .padding(10.0)
            .radius(p.k.radius.sm)
            .fill(p.k.c.layer_01)
            .child(
                text(message.to_string())
                    .key("message")
                    .role("alert")
                    .font(layout::DESCRIPTION)
                    .color(p.danger())
                    .wrap(),
            ),
    )
}

fn rule(p: Paint, key: &str) -> El {
    el().key(key)
        .w_full()
        .h(p.hair)
        .fill(p.k.c.border_muted)
        .a11y_hidden()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Pane, Ui, view};
    use rune::{Env, Runtime};

    fn frame(dark: bool, view_kind: View) -> Runtime<Ui> {
        let mut state = Ui::detached();
        state.pane = Pane::Writing;
        state.dark = Some(dark);
        state.saved.model = ModelId::GecT5Small;
        state.picker.installed_override = Some(vec![ModelId::RulesOnly, ModelId::GecT5Small]);
        state.open_picker();
        state.picker.view = view_kind;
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

    fn element(rt: &Runtime<Ui>, key: &str) -> rune::ElementInfo {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} is on screen"))
    }

    #[test]
    fn the_model_in_use_sits_on_a_surface_of_its_own_in_both_themes() {
        for dark in [true, false] {
            let rt = frame(dark, View::Compare);
            let k = rune_theme_opencode::kit(dark);
            let expected = if dark { k.c.layer_01 } else { k.c.layer_02 };
            let column = element(&rt, "picker-col-gec-t5-small");
            let sheet = element(&rt, "picker");
            assert_eq!(column.fill, expected, "dark={dark}");
            assert_ne!(
                column.fill, sheet.fill,
                "the column reads as a card in the sheet: dark={dark}"
            );
        }
    }

    #[test]
    fn the_comparison_shows_three_models_with_the_one_in_use_first() {
        let rt = frame(true, View::Compare);
        let columns: Vec<String> = rt
            .elements()
            .into_iter()
            .filter_map(|e| e.key)
            .filter(|key| key.starts_with("picker-col-"))
            .collect();
        assert_eq!(
            columns,
            [
                "picker-col-gec-t5-small",
                "picker-col-mend-v1-base",
                "picker-col-mend-v1-small"
            ]
        );
        assert!(rt.find("picker-more").is_some(), "the rest is a step away");
        assert!(
            rt.find("picker-scroll").is_none(),
            "the comparison never scrolls"
        );
    }

    #[test]
    fn the_rules_are_not_a_model_to_pick() {
        assert!(models().all(|id| id != ModelId::RulesOnly));
        assert_eq!(models().count(), ModelId::ALL.len() - 1);
        for view_kind in [View::Compare, View::All] {
            let rt = frame(true, view_kind);
            assert!(rt.find("picker-col-rules-only").is_none());
            assert!(rt.find("picker-row-rules-only").is_none());
            assert!(rt.find("use-rules-only").is_none());
        }
    }

    #[test]
    fn a_model_being_downloaded_stays_in_the_comparison() {
        assert_eq!(
            columns(None, Some(ModelId::CoeditLarge)),
            [
                ModelId::MendV1Base,
                ModelId::MendV1Small,
                ModelId::CoeditLarge
            ]
        );
        assert_eq!(
            columns(Some(ModelId::MendV1Small), Some(ModelId::MendV1Base)),
            [
                ModelId::MendV1Small,
                ModelId::MendV1Base,
                ModelId::GecT5Small
            ]
        );
        assert_eq!(
            columns(Some(ModelId::RulesOnly), None),
            [
                ModelId::MendV1Base,
                ModelId::MendV1Small,
                ModelId::GecT5Small
            ]
        );
    }

    #[test]
    fn the_full_list_scrolls_inside_the_window_with_every_model() {
        let rt = frame(true, View::All);
        assert!(rt.find("picker-scroll").is_some());
        for id in models() {
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some(&format!("picker-row-{}", id.info().key))),
                "{} is listed",
                id.info().key
            );
        }
        let sheet = element(&rt, "picker");
        assert!(
            sheet.rect[3] <= 620.0 - 32.0,
            "the sheet fits the window: {}",
            sheet.rect[3]
        );
    }

    #[test]
    fn no_measure_cell_is_singled_out_by_weight() {
        let rt = frame(true, View::Compare);
        let weights: Vec<f32> = rt
            .elements()
            .into_iter()
            .filter(|e| e.key.as_deref().is_some_and(|key| key.starts_with("value")))
            .filter_map(|e| e.text_style.map(|style| style.weight))
            .collect();
        assert!(weights.len() >= 9, "every measure cell has a value");
        let first = weights[0];
        assert!(
            weights.iter().all(|weight| *weight == first),
            "one weight across the table: {weights:?}"
        );
    }
}
