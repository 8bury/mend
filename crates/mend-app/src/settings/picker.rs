use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;

use mend_core::model::{ModelId, ModelInfo};
use rune::{Color, El, ScrollSpec, col, el, row, text};
use rune_kit::{
    Badge, Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Progress,
};

use super::Ui;
use super::layout::{self, Paint};

pub const SHEET_W: f32 = 740.0;
const SHEET_PX: f32 = 22.0;
const LABEL_W: f32 = 96.0;
const COL_W: f32 = 148.0;
const BAND_COLS: usize = 4;
const TABLE_MAX_H: f32 = 290.0;
const HEAD_H: f32 = 78.0;
const MEASURE_H: f32 = 30.0;
const ACTION_H: f32 = 54.0;
const CELL_PX: f32 = 8.0;
const DOT: f32 = 8.0;
const DIM_DARK: f32 = 0.68;
const DIM_LIGHT: f32 = 0.28;
const PERCENT: f32 = 100.0;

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

#[derive(Default)]
pub struct PickerState {
    pub open: bool,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Measure {
    Speed,
    Coverage,
    Size,
    License,
}

impl Measure {
    const ALL: [Measure; 4] = [
        Measure::Speed,
        Measure::Coverage,
        Measure::Size,
        Measure::License,
    ];

    fn key(self) -> &'static str {
        match self {
            Measure::Speed => "speed",
            Measure::Coverage => "coverage",
            Measure::Size => "size",
            Measure::License => "license",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Measure::Speed => "Speed",
            Measure::Coverage => "Coverage",
            Measure::Size => "Size",
            Measure::License => "License",
        }
    }

    fn value(self, info: &ModelInfo) -> String {
        match self {
            Measure::Speed => info.wait_label.to_string(),
            Measure::Coverage => info.coverage_label.to_string(),
            Measure::Size => match (info.id, info.size_mb) {
                (ModelId::LocalLlm, 0) => "Local server".to_string(),
                (_, 0) => "Built-in".to_string(),
                (_, size) => format!("{size} MB"),
            },
            Measure::License => info.license.to_string(),
        }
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
    let mut body = col()
        .key("picker")
        .role("dialog")
        .label("Grammar model")
        .w_full()
        .max_w(SHEET_W)
        .min_w(0.0)
        .radius(p.k.radius.lg)
        .fill(p.k.c.bg_base)
        .border(p.hair, p.k.c.border_weak);
    for shadow in &p.k.elevation.raised {
        body = body.box_shadow(*shadow);
    }
    body = body
        .child(header(p))
        .child(rule(p, "header-rule"))
        .child(table(ui, p));
    if let Some(message) = &ui.picker.error {
        body = body.child(error(p, message));
    }
    body.modal(true, |ui: &mut Ui| ui.close_picker())
}

fn header(p: Paint) -> El {
    row()
        .key("picker-header")
        .w_full()
        .px(SHEET_PX)
        .pt(18.0)
        .pb(14.0)
        .gap(12.0)
        .items_start()
        .child(
            col()
                .key("picker-copy")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text("Grammar model")
                        .key("title")
                        .font(p.title())
                        .color(p.text()),
                )
                .child(layout::description(
                    p,
                    "Scroll to compare all options. Model fixes appear as suggestions and are never auto-applied.",
                )),
        )
        .child(
            Button::new("Done")
                .variant(ButtonVariant::GhostMuted)
                .on_press(|ui: &mut Ui| ui.close_picker())
                .build(p.k)
                .key("picker-done"),
        )
}

fn table(ui: &Ui, p: Paint) -> El {
    let titles = [
        "Recommended & built-in",
        "Other local models",
        "Local server",
    ];
    let mut stack = col()
        .key("picker-table")
        .w_full()
        .max_h(TABLE_MAX_H)
        .px(SHEET_PX)
        .pt(12.0)
        .pb(16.0)
        .gap(14.0)
        .scroll(ScrollSpec::default());
    for (index, chunk) in ModelId::ALL.chunks(BAND_COLS).enumerate() {
        if let Some(title) = titles.get(index) {
            stack = stack.child(
                text(*title)
                    .key(format!("picker-band-title-{index}"))
                    .font(layout::DESCRIPTION)
                    .color(p.muted()),
            );
        }
        let mut band = row()
            .key(format!("picker-band-{index}"))
            .w_full()
            .items_start()
            .child(labels(p, index));
        for &id in chunk {
            band = band.child(model_column(ui, p, id));
        }
        stack = stack.child(band);
    }
    stack
}

fn labels(p: Paint, band: usize) -> El {
    let key = if band == 0 {
        "picker-labels".to_string()
    } else {
        format!("picker-labels-{band}")
    };
    let mut labels = col()
        .key(key)
        .w(LABEL_W)
        .shrink()
        .child(row().key("label-spacer").h(HEAD_H));
    for measure in Measure::ALL {
        labels = labels.child(
            col()
                .key(format!("label-{}", measure.key()))
                .w_full()
                .h(MEASURE_H)
                .child(rule(p, "label-rule"))
                .child(
                    row().key("cell").w_full().grow(1.0).center_y().child(
                        text(measure.label())
                            .key("text")
                            .font(layout::DESCRIPTION)
                            .color(p.muted()),
                    ),
                ),
        );
    }
    labels.child(row().key("label-action").h(ACTION_H))
}

fn active_fill(p: Paint) -> Color {
    if p.k.dark {
        p.k.c.layer_01
    } else {
        p.k.c.layer_02
    }
}

fn model_column(ui: &Ui, p: Paint, id: ModelId) -> El {
    let info = id.info();
    let is_installed = installed(ui, id);
    let active = ui.saved.model == id && is_installed;
    let mut column = col()
        .key(format!("picker-col-{}", info.key))
        .w(COL_W)
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    if active {
        column = column
            .fill(active_fill(p))
            .radius(p.k.radius.md)
            .border(p.hair, p.k.c.border_strong);
    }
    column = column.child(head(p, id));
    for measure in Measure::ALL {
        column = column.child(measure_cell(p, id, measure));
    }
    column.child(action(ui, p, id, is_installed, active))
}

fn head(p: Paint, id: ModelId) -> El {
    let info = id.info();
    let mut copy = col().key("copy").gap(4.0).child(
        text(info.name)
            .key("name")
            .font(p.k.ty.ui_medium)
            .color(p.text())
            .truncate(),
    );
    if info.recommended {
        copy = copy.child(
            row()
                .key("badge-row")
                .child(Badge::new("Recommended").build(p.k).key("recommended")),
        );
    }
    copy = copy.child(
        text(info.subtitle)
            .key("subtitle")
            .font(layout::DESCRIPTION)
            .color(p.muted())
            .truncate(),
    );
    row()
        .key(format!("head-{}", info.key))
        .w_full()
        .h(HEAD_H)
        .px(CELL_PX)
        .pt(12.0)
        .items_start()
        .child(copy)
}

fn measure_cell(p: Paint, id: ModelId, measure: Measure) -> El {
    let info = id.info();
    col()
        .key(format!("cell-{}-{}", info.key, measure.key()))
        .w_full()
        .h(MEASURE_H)
        .child(rule(p, "measure-rule"))
        .child(
            row()
                .key("cell")
                .w_full()
                .grow(1.0)
                .center_y()
                .px(CELL_PX)
                .child(
                    text(measure.value(info))
                        .key("value")
                        .font(p.k.ty.ui)
                        .color(p.muted())
                        .truncate(),
                ),
        )
}

fn action(ui: &Ui, p: Paint, id: ModelId, is_installed: bool, active: bool) -> El {
    let info = id.info();
    let body = if active {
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
    };
    col()
        .key(format!("action-{}", info.key))
        .w_full()
        .h(ACTION_H)
        .child(rule(p, "action-rule"))
        .child(
            row()
                .key("cell")
                .w_full()
                .grow(1.0)
                .center_y()
                .px(CELL_PX)
                .child(body),
        )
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
    let mut actions = row().key("installed").gap(6.0).center_y();
    if ui.saved.model != id {
        actions = actions.child(
            Button::new("Use")
                .control_size(ControlSize::Small)
                .on_press(move |ui: &mut Ui| ui.select_model(id))
                .build(p.k)
                .key(format!("use-{}", info.key)),
        );
    }
    if id.info().dir_name.is_some() {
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
    let label = match info.size_mb {
        0 => "Download".to_string(),
        size => format!("Download ({size} MB)"),
    };
    Button::new(label)
        .control_size(ControlSize::Small)
        .disabled(busy)
        .on_press(move |ui: &mut Ui| ui.start_download(id))
        .build(p.k)
        .key(format!("download-{}", info.key))
}

fn error(p: Paint, message: &str) -> El {
    row()
        .key("picker-error")
        .w_full()
        .mx(SHEET_PX)
        .mb(16.0)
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

    fn frame(dark: bool) -> Runtime<Ui> {
        let mut state = Ui::detached();
        state.pane = Pane::Writing;
        state.dark = Some(dark);
        state.saved.model = ModelId::GecT5Small;
        state.picker.installed_override = Some(vec![ModelId::RulesOnly, ModelId::GecT5Small]);
        state.picker.open = true;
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
            let rt = frame(dark);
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
    fn no_measure_cell_is_singled_out_by_weight() {
        let rt = frame(true);
        let weights: Vec<f32> = rt
            .elements()
            .into_iter()
            .filter(|e| e.key.as_deref().is_some_and(|key| key.starts_with("value")))
            .filter_map(|e| e.text_style.map(|style| style.weight))
            .collect();
        assert!(weights.len() >= 8, "every measure cell has a value");
        let first = weights[0];
        assert!(
            weights.iter().all(|weight| *weight == first),
            "one weight across the table: {weights:?}"
        );
    }
}
