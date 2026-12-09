mod about;
mod dictionary;
mod general;
mod layout;
mod picker;
mod store;
mod writing;

pub use picker::{DownloadEvent, DownloadState, PickerState, View as PickerView};
pub use store::{Disk, Memory, Store};

use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mend_core::model::{ModelId, Sensitivity};
use mend_core::settings::Settings as Saved;
use mend_core::{Dialect, Options, Tone};
use rune::{
    App, AppSpec, Cx, El, KeyEvent, ScrollSpec, Shortcut, ShortcutError, TextEdit, Tx, WindowSpec,
    col, el, row, text,
};
use rune_kit::{Keybind, ShortcutRecorder, ShortcutRecorderState, shortcut_error_message};

use crate::controller::{Attempt, Effect};
use crate::shortcut::{self, Keys, Owner};
use layout::{NAV_GAP, Paint, ROW_H_COMPACT, SIDEBAR_W};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const TRY_DELAY: f64 = 0.18;
const LOGIN_TICK: f64 = 2.0;
const KEY_TICK: Duration = Duration::from_millis(400);
const DOWNLOAD_TICK: Duration = Duration::from_millis(80);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    General,
    Writing,
    Dictionary,
    About,
}

impl Pane {
    pub const ALL: [Pane; 4] = [Pane::General, Pane::Writing, Pane::Dictionary, Pane::About];

    pub fn title(self) -> &'static str {
        match self {
            Pane::General => "General",
            Pane::Writing => "Writing",
            Pane::Dictionary => "Dictionary",
            Pane::About => "About",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Pane::General => "general",
            Pane::Writing => "writing",
            Pane::Dictionary => "dictionary",
            Pane::About => "about",
        }
    }

    fn icon(self) -> &'static rune::Icon {
        match self {
            Pane::General => &rune_theme_opencode::icons::SETTINGS_GEAR,
            Pane::Writing => &rune_theme_opencode::icons::PENCIL_LINE,
            Pane::Dictionary => &rune_theme_opencode::icons::OUTLINE_TEXT,
            Pane::About => &rune_theme_opencode::icons::INFO,
        }
    }
}

#[derive(Clone)]
pub struct TryLink {
    jobs: Option<Sender<Effect>>,
    results: Arc<Mutex<Vec<Attempt>>>,
}

impl TryLink {
    pub fn live(jobs: Sender<Effect>) -> Self {
        TryLink {
            jobs: Some(jobs),
            results: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn detached() -> Self {
        TryLink {
            jobs: None,
            results: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn ask(&self, text: &str) -> bool {
        match &self.jobs {
            Some(jobs) => jobs.send(Effect::Try(text.to_string())).is_ok(),
            None => false,
        }
    }

    pub fn reconfigure(&self, options: Options) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(Effect::Reconfigure(options));
        }
    }

    pub fn deliver(&self, attempt: Attempt) {
        if let Ok(mut results) = self.results.lock() {
            results.push(attempt);
        }
    }

    pub fn take(&self) -> Option<Attempt> {
        self.results
            .lock()
            .ok()
            .and_then(|mut results| results.pop())
    }

    pub fn clear(&self) {
        if let Ok(mut results) = self.results.lock() {
            results.clear();
        }
    }
}

pub struct Ui {
    pub pane: Pane,
    pub owner: Owner,
    pub dark: Option<bool>,
    pub saved: Saved,
    pub words: Vec<String>,
    pub problems: Vec<String>,
    pub file_error: Option<String>,
    pub file_warnings: Vec<String>,
    pub model_error: Option<String>,
    pub recorder: ShortcutRecorderState,
    pub shortcut_error: Option<String>,
    pub login_supported: bool,
    pub login_on: bool,
    pub login_note: Option<String>,
    pub login_error: Option<String>,
    pub note: Option<String>,
    pub word_error: Option<String>,
    pub word_edit: TextEdit,
    pub llm_url_edit: TextEdit,
    pub llm_model_edit: TextEdit,
    pub llm_error: Option<String>,
    pub try_edit: TextEdit,
    pub attempt: Option<Attempt>,
    pub asked: String,
    pub picker: PickerState,
    due: Option<(String, f64)>,
    login_clock: f64,
    persisted: Saved,
    download_pick: Option<ModelId>,
    installed: bool,
    store: Box<dyn Store>,
    keys: Arc<dyn Keys>,
    link: TryLink,
    quit: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Ui {
    pub fn new(
        store: Box<dyn Store>,
        keys: Arc<dyn Keys>,
        link: TryLink,
        problems: Vec<String>,
        owner: Owner,
    ) -> Self {
        let loaded = store.report();
        let saved = loaded.settings;
        let file_error = loaded.error;
        let file_warnings = loaded.warnings;
        let model_error = writing::model_failure(saved.model, saved.model.is_installed());
        let words = store.words();
        let persisted = saved.clone();
        let login_supported = store.login_supported();
        let mut llm_url_edit = TextEdit::default();
        if let Some(url) = &saved.llm_url {
            llm_url_edit.replace_text(url.clone());
        }
        let mut llm_model_edit = TextEdit::default();
        if let Some(name) = &saved.llm_model {
            llm_model_edit.replace_text(name.clone());
        }
        let mut ui = Ui {
            pane: Pane::General,
            owner,
            dark: None,
            saved,
            words,
            problems,
            file_error,
            file_warnings,
            model_error,
            recorder: ShortcutRecorderState::new(Some(keys.shortcut())),
            shortcut_error: None,
            login_supported,
            login_on: false,
            login_note: None,
            login_error: None,
            note: None,
            word_error: None,
            word_edit: TextEdit::default(),
            llm_url_edit,
            llm_model_edit,
            llm_error: None,
            try_edit: TextEdit::default(),
            attempt: None,
            asked: String::new(),
            picker: PickerState::default(),
            due: None,
            login_clock: 0.0,
            persisted,
            download_pick: None,
            installed: false,
            store,
            keys,
            link,
            quit: None,
        };
        ui.refresh_login();
        ui
    }

    fn refresh_login(&mut self) -> bool {
        let (on, note, error) = match self.store.login() {
            Ok(login) => (login.on, login.note, None),
            Err(message) => (false, None, Some(message)),
        };
        let changed = self.login_on != on || self.login_note != note || self.login_error != error;
        if changed {
            self.login_on = on;
            self.login_note = note;
            self.login_error = error;
        }
        changed
    }

    pub fn on_quit(&mut self, ask: impl Fn() + Send + Sync + 'static) {
        self.quit = Some(Arc::new(ask));
    }

    pub fn quit(&self) -> bool {
        let Some(ask) = &self.quit else {
            return false;
        };
        ask();
        true
    }

    pub fn detached() -> Self {
        Ui::new(
            Box::new(Memory::default()),
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        )
    }

    pub fn store(&self) -> &dyn Store {
        &*self.store
    }

    pub fn link(&self) -> &TryLink {
        &self.link
    }

    pub fn show(&mut self, pane: Pane) {
        self.pane = pane;
        self.words_changed();
        self.refresh_login();
        #[cfg(target_os = "macos")]
        drop_builtin_quit();
    }

    pub fn tone(&self) -> Tone {
        self.saved.tone
    }

    pub fn dialect(&self) -> Dialect {
        self.saved.dialect
    }

    pub fn brazilian(&self) -> bool {
        self.saved.brazilian_rules
    }

    pub fn sensitivity(&self) -> Sensitivity {
        self.saved.sensitivity
    }

    pub fn set_tone(&mut self, tone: Tone) {
        if self.saved.tone == tone {
            return;
        }
        self.saved.tone = tone;
        self.commit();
    }

    pub fn set_dialect(&mut self, dialect: Dialect) {
        if self.saved.dialect == dialect {
            return;
        }
        self.saved.dialect = dialect;
        self.commit();
    }

    pub fn set_brazilian(&mut self, on: bool) {
        if self.saved.brazilian_rules == on {
            return;
        }
        self.saved.brazilian_rules = on;
        self.commit();
    }

    pub fn set_sensitivity(&mut self, sensitivity: Sensitivity) {
        if self.saved.sensitivity == sensitivity {
            return;
        }
        self.saved.sensitivity = sensitivity;
        self.commit();
    }

    pub fn save_llm(&mut self) {
        let url = self.llm_url_edit.text.trim().to_string();
        if !url.is_empty() && !mend_core::llm::is_loopback_url(&url) {
            self.llm_error = Some(
                "Only local URLs (http://127.0.0.1, localhost or [::1]) are allowed.".to_string(),
            );
            return;
        }
        let model = self.llm_model_edit.text.trim().to_string();
        self.llm_error = None;
        self.saved.llm_url = (!url.is_empty()).then_some(url);
        self.saved.llm_model = (!model.is_empty()).then_some(model);
        self.commit();
    }

    pub fn apply_llm_preset(&mut self, url: &str) {
        self.llm_url_edit.replace_text(url.to_string());
        if self.llm_model_edit.text.trim().is_empty() {
            self.llm_model_edit
                .replace_text(mend_core::llm::DEFAULT_MODEL.to_string());
        }
        self.save_llm();
    }

    pub fn toggle_login(&mut self, on: bool) {
        match self.store.set_login(on) {
            Ok(()) => {
                self.refresh_login();
            }
            Err(message) => self.login_error = Some(message),
        }
    }

    pub fn add_word(&mut self) {
        let word = self.word_edit.text.trim().to_string();
        if word.is_empty() {
            return;
        }
        match self.store.add_word(&word) {
            Ok(true) => {
                self.word_edit.replace_text(String::new());
                self.word_error = None;
                self.words_changed();
            }
            Ok(false) => {
                self.word_edit.replace_text(String::new());
                self.word_error = Some(format!("{word} is already in your dictionary."));
            }
            Err(message) => self.word_error = Some(message),
        }
    }

    pub fn remove_word(&mut self, word: &str) {
        match self.store.remove_word(word) {
            Ok(_) => {
                self.word_error = None;
                self.words_changed();
            }
            Err(message) => self.word_error = Some(message),
        }
    }

    pub fn change_shortcut(&mut self, next: Option<&Shortcut>) -> Result<(), ShortcutError> {
        let Some(next) = next else {
            return Err(ShortcutError::InvalidAccelerator(
                "Mend keeps a shortcut".to_string(),
            ));
        };
        refuse_typing_chord(next, cfg!(target_os = "macos"))?;
        let previous = self.keys.shortcut();
        self.keys.change(next).map_err(ShortcutError::Backend)?;
        self.shortcut_error = None;
        let wanted = next.to_string();
        self.saved.shortcut = Some(wanted.clone());
        self.commit();
        if self.saved.shortcut.as_deref() != Some(wanted.as_str()) {
            self.keys
                .change(&previous)
                .map_err(ShortcutError::Backend)?;
        }
        Ok(())
    }

    pub fn options(&self) -> Options {
        self.saved.options(self.words.clone())
    }

    pub fn model_installed(&self, id: ModelId) -> bool {
        picker::installed(self, id)
    }

    pub fn open_picker(&mut self) {
        self.picker.open = true;
        self.picker.view = PickerView::Compare;
        self.picker.pinned = Some(self.saved.model).filter(|id| self.model_installed(*id));
        self.picker.armed_delete = None;
        self.picker.error = None;
    }

    pub fn show_picker(&mut self, view: PickerView) {
        self.picker.view = view;
        self.picker.armed_delete = None;
    }

    pub fn close_picker(&mut self) {
        self.picker.open = false;
        self.picker.armed_delete = None;
    }

    pub fn select_model(&mut self, id: ModelId) {
        self.saved.model = id;
        self.picker.armed_delete = None;
        self.picker.error = None;
        self.commit();
    }

    pub fn arm_delete(&mut self, id: ModelId) {
        self.picker.armed_delete = Some(id);
        self.picker.error = None;
    }

    pub fn disarm_delete(&mut self) {
        self.picker.armed_delete = None;
    }

    pub fn delete_model(&mut self, id: ModelId) {
        match id.delete() {
            Ok(()) => {
                self.picker.armed_delete = None;
                self.picker.error = None;
                if let Some(installed) = &mut self.picker.installed_override {
                    installed.retain(|kept| *kept != id);
                }
                self.commit();
            }
            Err(message) => self.picker.error = Some(message),
        }
    }

    pub fn start_download(&mut self, id: ModelId) {
        if self.picker.download.is_some() {
            return;
        }
        let (events, received) = std::sync::mpsc::channel();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::spawn(move || {
            let progress = events.clone();
            let result = mend_core::model::download(id, flag.as_ref(), |done, total| {
                let _ = progress.send(DownloadEvent::Progress(done, total));
            });
            let event = match result {
                Ok(_) => DownloadEvent::Done,
                Err(_) if flag.load(Ordering::Relaxed) => DownloadEvent::Cancelled,
                Err(message) => DownloadEvent::Failed(message),
            };
            let _ = events.send(event);
        });
        self.picker.armed_delete = None;
        self.picker.error = None;
        self.picker.download = Some(DownloadState {
            model: id,
            fraction: Some(0.0),
            bytes_done: 0,
            bytes_total: 0,
            cancel,
            events: Some(received),
        });
        self.download_pick = Some(self.saved.model);
    }

    pub fn cancel_download(&mut self) {
        if let Some(download) = &self.picker.download {
            download.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn commit(&mut self) {
        match self.store.save(&self.saved) {
            Ok(notes) => {
                let changed = self.persisted != self.saved;
                self.persisted = self.saved.clone();
                self.file_error = None;
                self.file_warnings.clear();
                self.note = save_note(&notes);
                self.refresh();
                if changed {
                    self.rerun();
                }
            }
            Err(message) => {
                self.saved = self.persisted.clone();
                self.note = Some(format!("Could not save: {message}"));
            }
        }
    }

    fn rerun(&mut self) {
        let typed = self.try_edit.text.trim().to_string();
        self.attempt = None;
        self.due = None;
        self.link.clear();
        self.ask(&typed);
    }

    fn refresh(&mut self) {
        self.link.reconfigure(self.options());
    }

    fn words_changed(&mut self) {
        self.words = self.store.words();
        self.refresh();
        self.rerun();
    }

    fn adopt(&mut self, attempt: Attempt) {
        if attempt.input.trim() == self.asked {
            self.attempt = Some(attempt);
        }
    }

    fn ask(&mut self, text: &str) {
        let trimmed = text.trim();
        self.asked = trimmed.to_string();
        if trimmed.is_empty() {
            self.attempt = None;
            return;
        }
        self.link.ask(trimmed);
    }
}

const TRAFFIC_LIGHTS_BAND: f32 = 24.0;

fn sidebar(ui: &Ui, p: Paint, traffic_lights: bool) -> El {
    let top = if traffic_lights {
        14.0 + TRAFFIC_LIGHTS_BAND
    } else {
        14.0
    };
    let mut nav = col().key("nav").w_full().gap(NAV_GAP);
    for pane in Pane::ALL {
        nav = nav.child(nav_row(ui, p, pane));
    }
    col()
        .key("sidebar")
        .role("navigation")
        .w(SIDEBAR_W)
        .h_full()
        .pt(top)
        .pb(12.0)
        .px(8.0)
        .child(brand_row(p))
        .child(nav)
        .child(el().key("spacer").grow(1.0))
        .child(quit_row(p))
}

fn brand_row(p: Paint) -> El {
    row()
        .key("brand")
        .w_full()
        .px(6.0)
        .pt(2.0)
        .pb(14.0)
        .gap(7.0)
        .center_y()
        .child(
            rune::icon(&crate::brand::MARK, 18.0)
                .key("brand-mark")
                .color(p.text())
                .a11y_hidden(),
        )
        .child(
            text("mend")
                .key("brand-name")
                .font(rune::TextStyle::new(15.0, 600.0).lh(20.0))
                .color(p.text()),
        )
}

fn nav_row(ui: &Ui, p: Paint, pane: Pane) -> El {
    let on = ui.pane == pane;
    let mut slot = row()
        .key(pane.key())
        .role("listitem")
        .label(pane.title())
        .w_full()
        .h(ROW_H_COMPACT)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(p.k.radius.sm)
        .hover(p.k.c.hover)
        .press(p.k.c.pressed)
        .on_press(move |ui: &mut Ui| ui.pane = pane);
    if on {
        slot = slot.fill(p.k.c.layer_02);
    }
    slot.child(
        rune::icon(pane.icon(), 16.0)
            .key("icon")
            .color(if on {
                p.k.c.icon_base
            } else {
                p.k.c.icon_muted
            })
            .a11y_hidden(),
    )
    .child(
        text(pane.title())
            .key("label")
            .font(p.k.ty.ui)
            .color(if on { p.text() } else { p.muted() })
            .truncate()
            .a11y_hidden(),
    )
}

fn quit_mend(ui: &mut Ui, tx: &mut Tx) {
    if !ui.quit() {
        tx.quit();
    }
}

fn quit_row(p: Paint) -> El {
    row()
        .key("quit")
        .role("button")
        .w_full()
        .h(ROW_H_COMPACT)
        .px(6.0)
        .center_y()
        .radius(p.k.radius.sm)
        .hover(p.k.c.hover)
        .press(p.k.c.pressed)
        .on_press_tx(quit_mend)
        .child(
            text("Quit Mend")
                .key("label")
                .font(p.k.ty.ui)
                .color(p.muted())
                .truncate(),
        )
}

fn shortcut_control(ui: &Ui, p: Paint) -> El {
    let recording = ui.recorder.is_recording();
    let change: &str = if recording { "Cancel" } else { "Change" };
    let recorder = ShortcutRecorder::new("shortcut-recorder", &ui.recorder, |ui: &mut Ui| {
        &mut ui.recorder
    })
    .label("Check selection")
    .width(132.0)
    .error_message(shortcut_words)
    .on_change(|ui: &mut Ui, next: Option<&Shortcut>, _: &mut Tx| ui.change_shortcut(next))
    .build(p.k);
    let mut row = row()
        .key("shortcut-control")
        .gap(8.0)
        .center_y()
        .child(recorder);
    let toggle = rune_kit::Button::new(change)
        .on_press_tx(move |ui: &mut Ui, tx: &mut Tx| {
            if ui.recorder.is_recording() {
                ui.recorder.cancel();
            } else {
                ui.recorder.begin();
                tx.focus("shortcut-recorder", true);
            }
        })
        .build(p.k)
        .key("shortcut-change");
    row = row.child(toggle);
    row
}

fn refuse_typing_chord(next: &Shortcut, macos: bool) -> Result<(), ShortcutError> {
    if macos && shortcut::types_characters(next) {
        return Err(ShortcutError::InvalidAccelerator(shortcut::typing_words(
            next,
        )));
    }
    Ok(())
}

fn shortcut_words(error: &ShortcutError, next: Option<&Shortcut>) -> String {
    match (next, error) {
        (None, _) => "Mend always keeps a shortcut. Record another one.".to_string(),
        (Some(shortcut), ShortcutError::InvalidAccelerator(_))
            if shortcut::types_characters(shortcut) =>
        {
            shortcut::typing_words(shortcut)
        }
        (Some(shortcut), ShortcutError::Backend(message)) => backend_words(Some(shortcut), message),
        (_, other) => shortcut_error_message(other, next),
    }
}

fn backend_words(shortcut: Option<&Shortcut>, message: &str) -> String {
    let kind = match message {
        "shortcut is already registered" => Some(ShortcutError::Conflict),
        "global shortcuts are unsupported in this desktop session" => {
            Some(ShortcutError::Unsupported)
        }
        "shortcut permission was declined" => Some(ShortcutError::PermissionDenied),
        _ => None,
    };
    match kind {
        Some(error) => shortcut_error_message(&error, shortcut),
        None => message.to_string(),
    }
}

fn keycaps(ui: &Ui, p: Paint) -> El {
    Keybind::new(&ui.recorder.keycaps())
        .build(p.k)
        .key("keycaps")
}

fn save_note(notes: &[String]) -> Option<String> {
    (!notes.is_empty()).then(|| format!("Saved, but {}.", notes.join(" ")))
}

fn panel(ui: &Ui, p: Paint) -> El {
    let mut body = match ui.pane {
        Pane::General => general::pane(ui, p),
        Pane::Writing => writing::pane(ui, p),
        Pane::Dictionary => dictionary::pane(ui, p),
        Pane::About => about::pane(ui, p),
    };
    if let Some(note) = &ui.note {
        body = body.child(
            text(note.clone())
                .key("save-error")
                .role("alert")
                .font(layout::DESCRIPTION)
                .color(p.danger())
                .wrap()
                .mx(layout::ROW_PX),
        );
    }
    col()
        .key("panel")
        .role("main")
        .grow(1.0)
        .shrink()
        .mt(8.0)
        .mr(8.0)
        .mb(8.0)
        .radius(p.k.radius.lg)
        .fill(p.k.c.bg_base)
        .border(p.hair, p.k.c.border_weak)
        .padding(p.hair)
        .clip_soft(0.0)
        .child(
            row()
                .key("pane-header")
                .w_full()
                .h(layout::HEADER_H)
                .px(layout::GUTTER)
                .center_y()
                .child(
                    text(ui.pane.title())
                        .key("pane-title")
                        .role("heading")
                        .level(1)
                        .font(p.title())
                        .color(p.text()),
                ),
        )
        .child(
            el().key("header-rule")
                .w_full()
                .h(p.hair)
                .fill(p.k.c.border_weak)
                .a11y_hidden(),
        )
        .child(
            col()
                .key("body")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .py(20.0)
                .scroll(ScrollSpec::default())
                .child(body),
        )
}

pub fn view(ui: &Ui, cx: &mut Cx<Ui>) -> El {
    let dark = ui.dark.unwrap_or_else(|| cx.system_dark());
    let p = Paint::new(dark, cx.env().scale);
    let window = row()
        .key("window")
        .role("none")
        .w_full()
        .h_full()
        .fill(p.k.c.bg_deep)
        .child(sidebar(ui, p, cx.titlebar_inset() > 0.0))
        .child(panel(ui, p));
    rune_kit::root(window, picker::overlays(ui, p))
}

fn poll(ui: &mut Ui, clock: f64, tx: &mut Tx) -> bool {
    #[cfg(target_os = "macos")]
    drop_builtin_quit();
    let mut changed = false;
    if !ui.installed {
        ui.installed = true;
        if let Err(message) = ui.keys.install() {
            ui.recorder.mark_unregistered();
            ui.shortcut_error = Some(backend_words(ui.recorder.shortcut(), &message));
            changed = true;
        }
    }
    if ui.shortcut_error.is_none() && !ui.keys.resolved() {
        tx.wake_after(KEY_TICK);
    }
    if ui.login_supported && clock - ui.login_clock >= LOGIN_TICK {
        ui.login_clock = clock;
        changed |= ui.refresh_login();
    }
    if let Some(attempt) = ui.link.take() {
        ui.adopt(attempt);
        ui.due = None;
        changed = true;
    }
    changed |= settle_shortcut(ui);
    changed |= settle_model(ui);
    if drain_download(ui) {
        changed = true;
    }
    let typed = ui.try_edit.text.trim().to_string();
    if typed == ui.asked {
        ui.due = None;
    } else {
        match ui.due.take() {
            Some((waiting, due)) if waiting == typed => {
                if clock >= due {
                    ui.ask(&typed);
                    changed = true;
                } else {
                    ui.due = Some((waiting, due));
                    tx.wake_after(Duration::from_millis(60));
                }
            }
            _ => {
                ui.due = Some((typed, clock + TRY_DELAY));
                tx.wake_after(Duration::from_millis(60));
            }
        }
    }
    if ui.picker.download.is_some() {
        tx.wake_after(DOWNLOAD_TICK);
    }
    changed
}

fn settle_shortcut(ui: &mut Ui) -> bool {
    let Some(message) = ui.keys.problem() else {
        return false;
    };
    let words = backend_words(ui.recorder.shortcut(), &message);
    if ui.shortcut_error.as_deref() == Some(words.as_str()) {
        return false;
    }
    ui.recorder.mark_unregistered();
    ui.shortcut_error = Some(words);
    true
}

fn settle_model(ui: &mut Ui) -> bool {
    let id = ui.saved.model;
    let next = writing::model_failure(id, ui.model_installed(id));
    if ui.model_error == next {
        return false;
    }
    ui.model_error = next;
    true
}

fn drain_download(ui: &mut Ui) -> bool {
    let mut events: Vec<DownloadEvent> = Vec::new();
    if let Some(receiver) = ui
        .picker
        .download
        .as_ref()
        .and_then(|download| download.events.as_ref())
    {
        while let Ok(event) = receiver.try_recv() {
            events.push(event);
        }
    }
    let mut changed = false;
    for event in events {
        let Some(download) = ui.picker.download.as_mut() else {
            break;
        };
        let model = download.model;
        match event {
            DownloadEvent::Progress(done, total) => {
                download.bytes_done = done;
                download.bytes_total = total;
                download.fraction =
                    (total > 0).then(|| (done as f32 / total as f32).clamp(0.0, 1.0));
            }
            DownloadEvent::Done => {
                ui.picker.download = None;
                if ui.download_pick.take() == Some(ui.saved.model) {
                    ui.select_model(model);
                }
            }
            DownloadEvent::Failed(message) => {
                ui.picker.download = None;
                ui.download_pick = None;
                ui.picker.error = Some(message);
            }
            DownloadEvent::Cancelled => {
                ui.picker.download = None;
                ui.download_pick = None;
            }
        }
        changed = true;
    }
    changed
}

fn on_key(ui: &mut Ui, key: &KeyEvent, _: &mut Tx) -> bool {
    if ui.picker.open && matches!(key.key, rune::Key::Escape) {
        ui.close_picker();
        return true;
    }
    false
}

pub fn spec() -> AppSpec<Ui> {
    AppSpec {
        min_size: Some((720.0, 516.0)),
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new("Mend", (860.0, 620.0), Ui::detached, view)
    }
}

const FLOATING_DESKTOPS: &[&str] = &[
    "KDE",
    "GNOME",
    "XFCE",
    "X-Cinnamon",
    "Cinnamon",
    "MATE",
    "LXQt",
    "LXDE",
    "Budgie",
    "Pantheon",
    "Unity",
    "Deepin",
];

fn desktop_floats_windows(desktops: &str) -> bool {
    desktops.split(':').any(|desktop| {
        FLOATING_DESKTOPS
            .iter()
            .any(|floating| desktop.eq_ignore_ascii_case(floating))
    })
}

pub fn window_spec(ui: Ui) -> WindowSpec<Ui> {
    let mut app = App::new(spec()).init(move || ui);
    #[cfg(target_os = "macos")]
    {
        app = app.standard_menus().menu_item(quit_menu_item());
    }
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if !desktop_floats_windows(&desktops) {
        app = app.float_on_open();
    }
    let options = rune::WindowOptions {
        visible: false,
        ..rune::WindowOptions::default()
    };
    WindowSpec::from_app("settings", app).options(options)
}

#[cfg(any(target_os = "macos", test))]
const QUIT_CHORD: &str = "super+q";

#[cfg(target_os = "macos")]
fn quit_menu_item() -> rune::MenuItem<Ui> {
    let cmd_q: Shortcut = QUIT_CHORD.parse().expect("the quit chord parses");
    rune::MenuItem::new("Quit Mend", quit_mend)
        .id("quit")
        .after("terminate:")
        .key_equivalent(cmd_q)
}

#[cfg(target_os = "macos")]
fn drop_builtin_quit() {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if DONE.load(Ordering::Relaxed) {
        return;
    }
    if remove_builtin_quit() {
        DONE.store(true, Ordering::Relaxed);
    }
}

#[cfg(target_os = "macos")]
fn remove_builtin_quit() -> bool {
    use objc2::runtime::{AnyObject, Sel};
    use objc2::{class, msg_send, sel};
    objc2::rc::autoreleasepool(|_| unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let root: *mut AnyObject = msg_send![app, mainMenu];
        if root.is_null() {
            return false;
        }
        let tops: isize = msg_send![root, numberOfItems];
        for top in 0..tops {
            let entry: *mut AnyObject = msg_send![root, itemAtIndex: top];
            if entry.is_null() {
                continue;
            }
            let menu: *mut AnyObject = msg_send![entry, submenu];
            if menu.is_null() {
                continue;
            }
            let count: isize = msg_send![menu, numberOfItems];
            let mut found: Option<*mut AnyObject> = None;
            for index in 0..count {
                let item: *mut AnyObject = msg_send![menu, itemAtIndex: index];
                if item.is_null() {
                    continue;
                }
                let action: Option<Sel> = msg_send![item, action];
                if action != Some(sel!(terminate:)) {
                    continue;
                }
                let target: *mut AnyObject = msg_send![item, target];
                if target.is_null() {
                    found = Some(item);
                    break;
                }
            }
            if let Some(item) = found {
                let _: () = msg_send![menu, removeItem: item];
            }
        }
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn the_quit_menu_chord_is_command_q() {
        let cmd_q: Shortcut = QUIT_CHORD.parse().expect("the quit chord parses");
        assert_eq!(cmd_q.to_string(), "super+q", "⌘ alone, on the Q key");
    }

    #[test]
    fn tiling_desktops_float_the_window_and_floating_desktops_do_not() {
        assert!(!desktop_floats_windows("Hyprland"));
        assert!(!desktop_floats_windows("sway"));
        assert!(!desktop_floats_windows(""));
        assert!(desktop_floats_windows("GNOME"));
        assert!(desktop_floats_windows("ubuntu:GNOME"));
        assert!(desktop_floats_windows("KDE"));
    }

    fn ui() -> Ui {
        Ui::new(
            Box::new(Memory::new(Saved::default(), vec!["Pedrinho".to_string()])),
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        )
    }

    #[test]
    fn the_quit_button_goes_through_the_shell_that_holds_the_clipboard() {
        use std::sync::atomic::AtomicUsize;

        let asked = Arc::new(AtomicUsize::new(0));
        let mut state = ui();
        let count = asked.clone();
        state.on_quit(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        assert!(state.quit(), "the shell takes the quit");
        assert_eq!(asked.load(Ordering::SeqCst), 1, "the shell was asked once");
        assert!(!ui().quit(), "a ui without a shell quits itself");
    }

    fn frame(state: Ui) -> Runtime<Ui> {
        let mut rt = Runtime::new(
            state,
            view,
            (860.0, 620.0),
            Env {
                system_dark: true,
                scale: 1.0,
            },
        );
        rt.poll = Some(poll);
        rt.on_key = Some(on_key);
        rt.frame(0.0);
        rt
    }

    fn picker_ui() -> Ui {
        let mut state = ui();
        state.picker.installed_override = Some(vec![ModelId::RulesOnly, ModelId::MendV1Base]);
        state
    }

    fn press(rt: &mut Runtime<Ui>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is on screen"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }

    fn escape(rt: &mut Runtime<Ui>) {
        rt.key(rune::KeyEvent {
            key: rune::Key::Escape,
            mods: rune::Mods::default(),
        });
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn the_grammar_model_row_opens_the_picker_and_escape_closes_it() {
        let mut rt = frame(picker_ui());
        rt.update(|ui, _| ui.pane = Pane::Writing);
        rt.frame(1.0);
        assert!(
            rt.find("model-row").is_some(),
            "the row sits under Checking"
        );
        assert!(rt.find("model-change").is_some());
        assert!(rt.find("picker").is_none(), "the picker starts closed");
        press(&mut rt, "model-change");
        assert!(rt.state.picker.open);
        assert!(rt.find("picker").is_some());
        assert!(
            rt.find("picker-col-mend-v1-base").is_some(),
            "the model in use leads the comparison"
        );
        press(&mut rt, "picker-more");
        assert_eq!(rt.state.picker.view, PickerView::All);
        assert!(rt.find("picker-row-gec-t5-small-fp32").is_some());
        press(&mut rt, "picker-back");
        assert_eq!(rt.state.picker.view, PickerView::Compare);
        press(&mut rt, "picker");
        assert!(
            rt.state.picker.open,
            "a press inside the sheet leaves it open"
        );
        press(&mut rt, "general");
        assert!(!rt.state.picker.open, "a press outside the sheet closes it");
        assert_eq!(
            rt.state.pane,
            Pane::Writing,
            "and does not reach what it covered"
        );
        rt.update(|ui, _| ui.open_picker());
        rt.frame(1.0);
        escape(&mut rt);
        assert!(!rt.state.picker.open, "escape closes the picker");
        assert!(rt.find("picker").is_none());
    }

    #[test]
    fn picking_a_model_saves_it_and_repoints_the_worker() {
        let mut rt = frame(picker_ui());
        rt.update(|ui, _| {
            ui.pane = Pane::Writing;
            ui.open_picker();
        });
        rt.frame(1.0);
        assert!(rt.find("in-use").is_some(), "the active model says so");
        press(&mut rt, "turn-off-model");
        assert_eq!(rt.state.saved.model, ModelId::RulesOnly);
        assert_eq!(rt.state.store().settings().model, ModelId::RulesOnly);
        assert_eq!(
            rt.state.options().model,
            None,
            "no model loads only the rules"
        );
        assert!(rt.find("in-use").is_none());
        assert!(
            rt.find("download-gec-t5-small").is_some(),
            "a missing model offers a download"
        );
        press(&mut rt, "use-mend-v1-base");
        assert_eq!(rt.state.saved.model, ModelId::MendV1Base);
    }

    #[test]
    fn deleting_takes_a_second_click_and_cancel_backs_out() {
        let mut state = picker_ui();
        state.saved.model = ModelId::RulesOnly;
        let mut rt = frame(state);
        rt.update(|ui, _| {
            ui.pane = Pane::Writing;
            ui.open_picker();
        });
        rt.frame(1.0);
        assert!(rt.find("confirm-mend-v1-base-delete").is_none());
        press(&mut rt, "delete-mend-v1-base");
        assert_eq!(rt.state.picker.armed_delete, Some(ModelId::MendV1Base));
        assert!(
            rt.find("confirm-mend-v1-base-delete").is_some(),
            "the first click arms it"
        );
        press(&mut rt, "cancel-mend-v1-base-delete");
        assert_eq!(rt.state.picker.armed_delete, None);
        assert!(
            rt.find("delete-mend-v1-base").is_some(),
            "cancelling puts the row back"
        );
    }

    #[test]
    fn a_model_that_cannot_be_deleted_reports_why() {
        let mut rt = frame(picker_ui());
        rt.update(|ui, _| {
            ui.open_picker();
            ui.delete_model(ModelId::RulesOnly);
        });
        rt.frame(1.0);
        let error = rt.state.picker.error.clone().expect("the failure is kept");
        assert!(error.contains("rules-only"), "{error}");
        assert!(rt.find("picker-error").is_some());
        assert_eq!(
            rt.state.saved.model,
            ModelId::MendV1Base,
            "the choice stands"
        );
    }

    #[test]
    fn download_progress_and_completion_select_the_model() {
        let (events, received) = std::sync::mpsc::channel();
        let mut rt = frame(picker_ui());
        rt.update(move |ui, _| {
            ui.open_picker();
            ui.download_pick = Some(ui.saved.model);
            ui.picker.download = Some(DownloadState {
                model: ModelId::GecT5SmallFull,
                fraction: Some(0.0),
                bytes_done: 0,
                bytes_total: 0,
                cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                events: Some(received),
            });
        });
        events
            .send(DownloadEvent::Progress(50, 100))
            .expect("the download reports progress");
        rt.frame(1.0);
        let fraction = rt
            .state
            .picker
            .download
            .as_ref()
            .and_then(|download| download.fraction);
        assert_eq!(fraction, Some(0.5));
        assert!(rt.find("cancel-download").is_some());
        assert!(
            rt.wake_deadline().is_some(),
            "the download keeps the window polling"
        );
        events
            .send(DownloadEvent::Done)
            .expect("the download finishes");
        rt.frame(1.0);
        assert!(rt.state.picker.download.is_none());
        assert_eq!(rt.state.saved.model, ModelId::GecT5SmallFull);
        assert_eq!(rt.state.store().settings().model, ModelId::GecT5SmallFull);
    }

    #[test]
    fn a_download_is_processed_without_any_input() {
        let (events, received) = std::sync::mpsc::channel();
        let mut state = picker_ui();
        let chosen = state.saved.model;
        state.download_pick = Some(chosen);
        state.picker.download = Some(DownloadState {
            model: ModelId::GecT5SmallFull,
            fraction: Some(0.1),
            bytes_done: 10,
            bytes_total: 100,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            events: Some(received),
        });
        let mut rt = frame(state);
        rt.frame(1.0);
        assert!(
            rt.wake_deadline().is_some(),
            "an idle window with a download asks for a frame"
        );
        events
            .send(DownloadEvent::Done)
            .expect("the download finishes");
        rt.frame(1.2);
        assert!(
            rt.state.picker.download.is_none(),
            "the done event is seen without a pointer move"
        );
        assert!(
            rt.wake_deadline().is_none(),
            "and the window goes idle once it is over"
        );
        assert_eq!(rt.state.saved.model, ModelId::GecT5SmallFull);
    }

    #[test]
    fn a_download_does_not_override_a_model_picked_meanwhile() {
        let (events, received) = std::sync::mpsc::channel();
        let mut state = picker_ui();
        let chosen = state.saved.model;
        state.download_pick = Some(chosen);
        state.picker.download = Some(DownloadState {
            model: ModelId::GecT5SmallFull,
            fraction: Some(0.4),
            bytes_done: 40,
            bytes_total: 100,
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            events: Some(received),
        });
        let mut rt = frame(state);
        rt.update(|ui, _| ui.open_picker());
        rt.frame(1.0);
        press(&mut rt, "turn-off-model");
        assert_eq!(rt.state.saved.model, ModelId::RulesOnly);
        events
            .send(DownloadEvent::Done)
            .expect("the download finishes");
        rt.frame(1.2);
        assert!(rt.state.picker.download.is_none());
        assert_eq!(
            rt.state.saved.model,
            ModelId::RulesOnly,
            "the choice made during it stands"
        );
        assert_eq!(rt.state.store().settings().model, ModelId::RulesOnly);
    }

    #[test]
    fn a_failed_download_keeps_the_choice_and_shows_the_reason() {
        let (events, received) = std::sync::mpsc::channel();
        let mut rt = frame(picker_ui());
        rt.update(move |ui, _| {
            ui.open_picker();
            ui.picker.download = Some(DownloadState {
                model: ModelId::GecT5SmallFull,
                fraction: Some(0.2),
                bytes_done: 20,
                bytes_total: 100,
                cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                events: Some(received),
            });
        });
        events
            .send(DownloadEvent::Failed("the network went away".to_string()))
            .expect("it fails");
        rt.frame(1.0);
        assert!(rt.state.picker.download.is_none());
        assert_eq!(
            rt.state.picker.error.as_deref(),
            Some("the network went away")
        );
        assert_eq!(rt.state.saved.model, ModelId::MendV1Base);
    }

    #[test]
    fn the_brand_clears_the_macos_traffic_lights() {
        let mut rt = frame(ui());
        let bare = rt.presented("brand").expect("the brand is on screen").0;
        rt.set_titlebar_inset(67.0);
        rt.frame(1.0);
        let under = rt.presented("brand").expect("the brand is on screen").0;
        assert!(
            under[1] >= 20.0 + 12.0,
            "the brand starts below the traffic lights: {under:?}"
        );
        assert_eq!(
            under[1] - bare[1],
            TRAFFIC_LIGHTS_BAND,
            "and only moves down where they are drawn"
        );
    }

    #[test]
    fn the_sidebar_switches_panes() {
        let mut rt = frame(ui());
        let (x, y) = rt
            .find("writing")
            .expect("the writing row is in the sidebar");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.pane, Pane::Writing);
        assert!(rt.find("pane-title").is_some());
    }

    #[test]
    fn picking_formal_saves_it_and_reconfigures() {
        let mut rt = frame(ui());
        rt.update(|ui, _| ui.pane = Pane::Writing);
        rt.frame(1.0);
        let (x, y) = rt.find("tone/segment1").expect("the formal segment");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.tone(), Tone::Formal);
        assert_eq!(rt.state.store().settings().tone, Tone::Formal);
    }

    #[test]
    fn adding_and_removing_words_writes_through_the_store() {
        let mut rt = frame(ui());
        rt.update(|ui, _| ui.pane = Pane::Dictionary);
        rt.frame(1.0);
        rt.update(|ui, _| ui.word_edit.replace_text("Gazebo".to_string()));
        rt.update(|ui, _| ui.add_word());
        assert_eq!(
            rt.state.words,
            vec!["Gazebo".to_string(), "Pedrinho".to_string()]
        );
        rt.update(|ui, _| ui.remove_word("Pedrinho"));
        assert_eq!(rt.state.words, vec!["Gazebo".to_string()]);
        assert_eq!(rt.state.store().words(), vec!["Gazebo".to_string()]);
    }

    #[test]
    fn the_change_button_records_a_new_chord_and_saves_it() {
        let mut rt = frame(ui());
        let (x, y) = rt.find("shortcut-change").expect("the change button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.recorder.is_recording());
        let mods = rune::Mods {
            ctrl: true,
            alt: true,
            ..rune::Mods::default()
        };
        rt.physical_input(rune::PhysicalInput::Key {
            key: rune::PhysicalKeyCode::KeyJ,
            mods,
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Default::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.recorder.is_recording());
        assert_eq!(rt.state.saved.shortcut.as_deref(), Some("ctrl+alt+j"));
        assert_eq!(
            rt.state.store().settings().shortcut.as_deref(),
            Some("ctrl+alt+j")
        );
    }

    #[test]
    fn escape_leaves_the_recorded_chord_alone() {
        let mut rt = frame(ui());
        let before = rt.state.saved.shortcut.clone();
        let (x, y) = rt.find("shortcut-change").expect("the change button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        rt.physical_input(rune::PhysicalInput::Key {
            key: rune::PhysicalKeyCode::Escape,
            mods: rune::Mods::default(),
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Default::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.recorder.is_recording());
        assert_eq!(rt.state.saved.shortcut, before);
    }

    #[test]
    fn a_hyprland_shortcut_shows_the_bind_line_and_no_change_button() {
        let mut state = ui();
        state.owner = Owner::Hyprland;
        let rt = frame(state);
        assert!(rt.find("hyprland-bind").is_some());
        assert!(rt.find("shortcut-change").is_none());
        assert!(rt.find("copy-bind").is_some());
    }

    #[test]
    fn the_try_card_asks_the_worker_and_shows_what_comes_back() {
        let (jobs, asked) = std::sync::mpsc::channel();
        let link = TryLink::live(jobs);
        let state = Ui::new(
            Box::new(Memory::default()),
            Arc::new(shortcut::Fixed::default()),
            link.clone(),
            Vec::new(),
            Owner::App,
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
        rt.update(|ui, _| ui.pane = Pane::Writing);
        rt.update(|ui, _| ui.try_edit.replace_text("I have 25 years".to_string()));
        rt.frame(0.0);
        poll(&mut rt.state, 0.0, &mut Tx::default());
        poll(&mut rt.state, 0.4, &mut Tx::default());
        match asked.try_recv() {
            Ok(Effect::Try(text)) => assert_eq!(text, "I have 25 years"),
            other => panic!("the try card asks for its text: {other:?}"),
        }
        link.deliver(Attempt {
            input: "I have 25 years".to_string(),
            fixed: "I am 25 years old".to_string(),
            changes: 1,
            suggestions: Vec::new(),
        });
        poll(&mut rt.state, 0.8, &mut Tx::default());
        rt.frame(0.8);
        assert_eq!(
            rt.state
                .attempt
                .as_ref()
                .map(|attempt| attempt.fixed.as_str()),
            Some("I am 25 years old")
        );
        assert!(rt.find("try-result").is_some());
        assert!(rt.find("try-input").is_some());
    }

    #[test]
    fn a_separator_keeps_the_row_inset_on_both_sides() {
        let mut rt = frame(ui());
        rt.update(|ui, _| ui.pane = Pane::Dictionary);
        rt.update(|ui, _| ui.words = vec!["Gazebo".to_string(), "Tmux".to_string()]);
        rt.frame(1.0);
        let ([row_x, _, row_w, _], _) = rt.presented("word-0").expect("the first word row");
        let ([rule_x, _, rule_w, _], _) = rt
            .presented("separator-1/rule")
            .expect("the rule above the second word");
        let inset = layout::ROW_PX;
        assert!(
            (rule_x - row_x - inset).abs() < 1.0,
            "the rule starts at the row inset: {rule_x} vs {row_x}"
        );
        assert!(
            (row_x + row_w - rule_x - rule_w - inset).abs() < 1.0,
            "the rule stops at the row inset from the card edge: {} vs {}",
            rule_x + rule_w,
            row_x + row_w
        );
    }

    #[test]
    fn the_try_card_previews_the_fix_and_the_clean_state() {
        let mut rt = frame(ui());
        rt.update(|ui, _| ui.pane = Pane::Writing);
        rt.frame(1.0);
        assert!(rt.find("empty").is_some(), "an empty input shows a hint");
        assert!(rt.find("fixed").is_none());
        rt.update(|ui, _| {
            ui.try_edit.replace_text("I have 25 years".to_string());
            ui.attempt = Some(Attempt {
                input: "I have 25 years".to_string(),
                fixed: "I am 25 years old".to_string(),
                changes: 1,
                suggestions: Vec::new(),
            });
        });
        rt.frame(1.0);
        assert!(rt.find("fixed").is_some(), "the fix draws as a diff");
        assert!(
            rt.find("changes").is_some(),
            "the change count follows the diff"
        );
        assert!(rt.find("clean-label").is_none());
        rt.update(|ui, _| {
            ui.try_edit
                .replace_text("This looks good to me.".to_string());
            ui.attempt = Some(Attempt {
                input: "This looks good to me.".to_string(),
                fixed: "This looks good to me.".to_string(),
                changes: 0,
                suggestions: Vec::new(),
            });
        });
        rt.frame(1.0);
        assert!(
            rt.find("clean-label").is_some(),
            "no changes says looks good"
        );
        assert!(rt.find("clean-mark").is_some(), "with the success check");
        assert!(rt.find("fixed").is_none());
    }

    #[test]
    fn the_writing_pane_holds_checking_and_the_additional_packs() {
        let mut rt = frame(ui());
        rt.update(|ui, _| ui.pane = Pane::Writing);
        rt.frame(1.0);
        assert!(rt.find("checking/card/tone-row").is_some());
        assert!(rt.find("checking/card/english-row").is_some());
        assert!(rt.find("checking/card/model-row").is_some());
        assert!(rt.find("checking/card/brazilian-row").is_none());
        assert!(rt.find("packs/card/brazilian-row").is_some());
        assert!(rt.find("brazilian-switch").is_some());
        assert!(rt.find("try-input").is_some());
    }

    fn alert(rt: &Runtime<Ui>, row: &str) -> Option<String> {
        rt.elements()
            .into_iter()
            .filter(|e| e.path.contains(row) && e.role == "alert")
            .find_map(|e| e.text)
    }

    #[test]
    fn a_settings_file_that_cannot_be_read_says_so_on_the_general_pane() {
        let store = Memory::default().reporting(
            Vec::new(),
            Some("expected an equals, found a newline at line 2".to_string()),
        );
        let state = Ui::new(
            Box::new(store),
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        );
        let rt = frame(state);
        let note = alert(&rt, "file-note-0").expect("the pane says the file has a problem");
        assert!(note.contains("expected an equals"), "{note}");
        assert!(note.contains("saving will keep a backup"), "{note}");
        assert!(
            rt.find("check-selection").is_some(),
            "the rest of the pane still draws"
        );
    }

    #[test]
    fn a_setting_with_an_invalid_value_is_named_on_the_general_pane() {
        let store = Memory::default().reporting(
            vec!["tone must be casual or formal, not \"loud\" (using casual)".to_string()],
            None,
        );
        let state = Ui::new(
            Box::new(store),
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        );
        let rt = frame(state);
        let note = alert(&rt, "file-note-0").expect("the pane names the rejected value");
        assert!(note.contains("tone must be casual or formal"), "{note}");
        assert!(
            !note.contains("Mend is using the defaults"),
            "only a parse error resets everything"
        );
    }

    #[test]
    fn saving_clears_the_file_problem_and_keeps_the_backup_note() {
        let store = Memory::default()
            .reporting(Vec::new(), Some("expected an equals".to_string()))
            .saving_notes(vec![
                "settings.toml could not be read (line 1); kept a copy in /home/user/.config/mend/settings.toml.bak"
                    .to_string(),
            ]);
        let state = Ui::new(
            Box::new(store),
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        );
        let mut rt = frame(state);
        assert!(alert(&rt, "file-note-0").is_some());
        rt.update(|ui, _| ui.set_tone(Tone::Formal));
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.file_error.is_none(),
            "the file is valid once saved"
        );
        assert!(
            rt.find("file-note-0").is_none(),
            "so the pane stops warning"
        );
        let note = rt.state.note.clone().expect("the backup is kept visible");
        assert!(note.starts_with("Saved, but "), "{note}");
        assert!(note.contains("settings.toml.bak"), "{note}");
        assert!(rt.find("save-error").is_some());
    }

    #[test]
    fn the_version_appears_only_on_the_about_pane() {
        let mut rt = frame(ui());
        let versioned = |rt: &Runtime<Ui>| {
            rt.elements()
                .into_iter()
                .filter(|e| e.text.as_deref().is_some_and(|text| text.contains(VERSION)))
                .count()
        };
        assert_eq!(versioned(&rt), 0, "the sidebar does not repeat the version");
        rt.update(|ui, _| ui.pane = Pane::About);
        rt.frame(1.0);
        assert_eq!(versioned(&rt), 1, "the about pane names it once");
        assert!(rt.find("version-value").is_some());
    }

    #[test]
    fn a_failed_save_is_shown_on_the_pane() {
        let store = Memory::default().failing_save("the disk is full");
        let state = Ui::new(
            Box::new(store),
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        );
        let mut rt = frame(state);
        rt.update(|ui, _| ui.set_tone(Tone::Formal));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.note.as_deref(),
            Some("Could not save: the disk is full")
        );
        assert!(rt.find("save-error").is_some());
    }

    #[test]
    fn a_failed_save_puts_the_pane_back_and_keeps_the_warning() {
        let (jobs, asked) = std::sync::mpsc::channel();
        let store = Memory::default().failing_save("the disk is full");
        let state = Ui::new(
            Box::new(store),
            Arc::new(shortcut::Fixed::default()),
            TryLink::live(jobs),
            Vec::new(),
            Owner::App,
        );
        let mut rt = frame(state);
        rt.update(|ui, _| ui.pane = Pane::Writing);
        rt.frame(1.0);
        rt.update(|ui, _| ui.set_tone(Tone::Formal));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.tone(),
            Tone::Casual,
            "the pane shows what is stored again"
        );
        assert_eq!(rt.state.store().settings().tone, Tone::Casual);
        assert!(
            asked.try_recv().is_err(),
            "an unsaved change never reaches the checker"
        );
        rt.update(|ui, _| ui.show(Pane::Writing));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.note.as_deref(),
            Some("Could not save: the disk is full")
        );
        assert!(
            rt.find("save-error").is_some(),
            "reopening the window keeps the warning"
        );
    }

    #[test]
    fn adding_a_word_that_is_already_listed_says_so() {
        let mut rt = frame(ui());
        rt.update(|ui, _| ui.pane = Pane::Dictionary);
        rt.frame(1.0);
        rt.update(|ui, _| ui.word_edit.replace_text("pedrinho".to_string()));
        rt.update(|ui, _| ui.add_word());
        rt.frame(1.0);
        assert_eq!(
            rt.state.words,
            vec!["Pedrinho".to_string()],
            "the list keeps one entry"
        );
        assert_eq!(
            rt.state.word_error.as_deref(),
            Some("pedrinho is already in your dictionary.")
        );
        assert!(
            rt.state.word_edit.text.is_empty(),
            "the field clears either way"
        );
        assert!(
            rt.find("word-0").is_some(),
            "the existing word is still listed"
        );
    }

    #[test]
    fn showing_the_window_reloads_words_added_meanwhile() {
        let (jobs, asked) = std::sync::mpsc::channel();
        let state = Ui::new(
            Box::new(Memory::new(Saved::default(), vec!["Pedrinho".to_string()])),
            Arc::new(shortcut::Fixed::default()),
            TryLink::live(jobs),
            Vec::new(),
            Owner::App,
        );
        let mut rt = frame(state);
        rt.state
            .store()
            .add_word("Gazebo")
            .expect("the popup adds a word");
        rt.update(|ui, _| ui.show(Pane::Dictionary));
        rt.frame(1.0);
        assert_eq!(
            rt.state.words,
            vec!["Gazebo".to_string(), "Pedrinho".to_string()]
        );
        assert!(
            rt.find("word-0").is_some(),
            "the word added elsewhere is listed"
        );
        match asked.try_recv() {
            Ok(Effect::Reconfigure(options)) => {
                assert!(
                    options.words.contains(&"Gazebo".to_string()),
                    "the checker keeps it too"
                )
            }
            other => panic!("opening the window repoints the checker: {other:?}"),
        }
    }

    #[test]
    fn showing_the_window_drops_a_preview_computed_before_the_words_changed() {
        let (jobs, asked) = std::sync::mpsc::channel();
        let link = TryLink::live(jobs);
        let state = Ui::new(
            Box::new(Memory::new(Saved::default(), vec!["Pedrinho".to_string()])),
            Arc::new(shortcut::Fixed::default()),
            link.clone(),
            Vec::new(),
            Owner::App,
        );
        let mut rt = frame(state);
        rt.update(|ui, _| ui.pane = Pane::Writing);
        rt.update(|ui, _| ui.try_edit.replace_text("I apreciate it.".to_string()));
        rt.frame(0.0);
        poll(&mut rt.state, 0.0, &mut Tx::default());
        poll(&mut rt.state, 0.4, &mut Tx::default());
        link.deliver(Attempt {
            input: "I apreciate it.".to_string(),
            fixed: "I appreciate it.".to_string(),
            changes: 1,
            suggestions: Vec::new(),
        });
        poll(&mut rt.state, 0.8, &mut Tx::default());
        assert!(
            rt.state.attempt.is_some(),
            "the card shows the answer it was given"
        );
        while asked.try_recv().is_ok() {}
        rt.state
            .store()
            .add_word("apreciate")
            .expect("the popup adds a word");
        rt.update(|ui, _| ui.show(Pane::Writing));
        assert!(
            rt.state.attempt.is_none(),
            "the preview computed without the word goes"
        );
        match asked.try_recv() {
            Ok(Effect::Reconfigure(options)) => assert!(
                options.words.contains(&"apreciate".to_string()),
                "the checker learns the word first: {options:?}"
            ),
            other => panic!("the checker is repointed first: {other:?}"),
        }
        match asked.try_recv() {
            Ok(Effect::Try(text)) => assert_eq!(text, "I apreciate it."),
            other => panic!("the card asks again with the new word: {other:?}"),
        }
    }

    #[test]
    fn changing_a_setting_asks_the_try_card_again() {
        let (jobs, asked) = std::sync::mpsc::channel();
        let link = TryLink::live(jobs);
        let state = Ui::new(
            Box::new(Memory::default()),
            Arc::new(shortcut::Fixed::default()),
            link.clone(),
            Vec::new(),
            Owner::App,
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
        rt.update(|ui, _| ui.pane = Pane::Writing);
        rt.update(|ui, _| ui.try_edit.replace_text("i think we are good.".to_string()));
        rt.frame(0.0);
        poll(&mut rt.state, 0.0, &mut Tx::default());
        poll(&mut rt.state, 0.4, &mut Tx::default());
        match asked.try_recv() {
            Ok(Effect::Try(text)) => assert_eq!(text, "i think we are good."),
            other => panic!("the try card asks for its text: {other:?}"),
        }
        link.deliver(Attempt {
            input: "i think we are good.".to_string(),
            fixed: "i think we are good.".to_string(),
            changes: 0,
            suggestions: Vec::new(),
        });
        poll(&mut rt.state, 0.8, &mut Tx::default());
        assert!(
            rt.state.attempt.is_some(),
            "the answer computed before is shown"
        );
        rt.update(|ui, _| ui.set_tone(Tone::Formal));
        assert!(rt.state.attempt.is_none(), "the stale answer goes");
        match asked.try_recv() {
            Ok(Effect::Reconfigure(options)) => assert_eq!(options.tone, Tone::Formal),
            other => panic!("the checker is repointed first: {other:?}"),
        }
        match asked.try_recv() {
            Ok(Effect::Try(text)) => assert_eq!(text, "i think we are good."),
            other => panic!("the card asks again with the new settings: {other:?}"),
        }
    }

    #[test]
    fn accepting_a_word_asks_the_try_card_again() {
        let (jobs, asked) = std::sync::mpsc::channel();
        let link = TryLink::live(jobs);
        let state = Ui::new(
            Box::new(Memory::default()),
            Arc::new(shortcut::Fixed::default()),
            link.clone(),
            Vec::new(),
            Owner::App,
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
        rt.update(|ui, _| ui.pane = Pane::Dictionary);
        rt.update(|ui, _| ui.try_edit.replace_text("I apreciate it.".to_string()));
        rt.frame(0.0);
        poll(&mut rt.state, 0.0, &mut Tx::default());
        poll(&mut rt.state, 0.4, &mut Tx::default());
        match asked.try_recv() {
            Ok(Effect::Try(text)) => assert_eq!(text, "I apreciate it."),
            other => panic!("the try card asks for its text: {other:?}"),
        }
        link.deliver(Attempt {
            input: "I apreciate it.".to_string(),
            fixed: "I appreciate it.".to_string(),
            changes: 1,
            suggestions: Vec::new(),
        });
        poll(&mut rt.state, 0.8, &mut Tx::default());
        assert!(
            rt.state.attempt.is_some(),
            "the answer computed before is shown"
        );
        rt.update(|ui, _| {
            ui.word_edit.replace_text("apreciate".to_string());
            ui.add_word();
        });
        assert!(
            rt.state.attempt.is_none(),
            "the preview computed without the word goes"
        );
        match asked.try_recv() {
            Ok(Effect::Reconfigure(options)) => assert!(
                options.words.contains(&"apreciate".to_string()),
                "the checker learns the word first: {options:?}"
            ),
            other => panic!("the checker is repointed first: {other:?}"),
        }
        match asked.try_recv() {
            Ok(Effect::Try(text)) => assert_eq!(text, "I apreciate it."),
            other => panic!("the card asks again with the new word: {other:?}"),
        }
    }

    struct RefusingKeys {
        current: std::sync::Mutex<Shortcut>,
        registered: std::sync::atomic::AtomicBool,
    }

    impl RefusingKeys {
        fn new() -> Self {
            RefusingKeys {
                current: std::sync::Mutex::new(shortcut::parse(shortcut::DEFAULT)),
                registered: std::sync::atomic::AtomicBool::new(false),
            }
        }
    }

    impl Keys for RefusingKeys {
        fn shortcut(&self) -> Shortcut {
            self.current
                .lock()
                .map(|current| current.clone())
                .unwrap_or_else(|_| shortcut::parse(shortcut::DEFAULT))
        }

        fn install(&self) -> Result<(), String> {
            if self.registered.load(Ordering::Relaxed) {
                return Ok(());
            }
            Err("shortcut is already registered".to_string())
        }

        fn change(&self, next: &Shortcut) -> Result<(), String> {
            if let Ok(mut current) = self.current.lock() {
                *current = next.clone();
            }
            self.registered.store(true, Ordering::Relaxed);
            Ok(())
        }
    }

    struct LateKeys {
        current: std::sync::Mutex<Shortcut>,
        refused: std::sync::Mutex<Option<String>>,
    }

    impl LateKeys {
        fn new() -> Self {
            LateKeys {
                current: std::sync::Mutex::new(shortcut::parse(shortcut::DEFAULT)),
                refused: std::sync::Mutex::new(None),
            }
        }

        fn refuse(&self, message: &str) {
            if let Ok(mut refused) = self.refused.lock() {
                *refused = Some(message.to_string());
            }
        }
    }

    impl Keys for LateKeys {
        fn shortcut(&self) -> Shortcut {
            self.current
                .lock()
                .map(|current| current.clone())
                .unwrap_or_else(|_| shortcut::parse(shortcut::DEFAULT))
        }

        fn install(&self) -> Result<(), String> {
            Ok(())
        }

        fn change(&self, next: &Shortcut) -> Result<(), String> {
            if let Ok(mut current) = self.current.lock() {
                *current = next.clone();
            }
            if let Ok(mut refused) = self.refused.lock() {
                *refused = None;
            }
            Ok(())
        }

        fn problem(&self) -> Option<String> {
            self.refused.lock().ok().and_then(|refused| refused.clone())
        }

        fn resolved(&self) -> bool {
            self.refused
                .lock()
                .map(|refused| refused.is_some())
                .unwrap_or(true)
        }
    }

    #[test]
    fn a_shortcut_that_fails_after_launch_shows_up_in_the_row() {
        let keys = Arc::new(LateKeys::new());
        let state = Ui::new(
            Box::new(Memory::default()),
            keys.clone(),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        );
        let mut rt = frame(state);
        assert!(
            rt.state.shortcut_error.is_none(),
            "the window opens before the chord is taken"
        );
        assert!(alert(&rt, "check-selection").is_none());
        assert!(
            rt.wake_deadline().is_some(),
            "the window keeps looking until the registration lands"
        );
        keys.refuse("shortcut is already registered");
        rt.frame(1.0);
        assert_eq!(
            rt.state.shortcut_error.as_deref(),
            Some(
                format!(
                    "{} is already in use.",
                    shortcut::chord(&shortcut::parse(shortcut::DEFAULT))
                )
                .as_str()
            )
        );
        let note = alert(&rt, "check-selection").expect("the row says why");
        assert!(note.contains("already in use"), "{note}");
        rt.frame(1.5);
        assert!(
            rt.wake_deadline().is_none(),
            "and stops polling once the row has something to say"
        );
        press(&mut rt, "shortcut-change");
        rt.physical_input(rune::PhysicalInput::Key {
            key: rune::PhysicalKeyCode::KeyM,
            mods: rune::Mods {
                ctrl: true,
                alt: true,
                ..rune::Mods::default()
            },
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Default::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.shortcut_error.is_none(),
            "recording the same chord clears the warning"
        );
        assert_eq!(keys.problem(), None, "and the chord is registered again");
    }

    #[test]
    fn a_shortcut_that_failed_at_launch_can_be_recorded_again() {
        let keys = Arc::new(RefusingKeys::new());
        let state = Ui::new(
            Box::new(Memory::default()),
            keys.clone(),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        );
        let mut rt = frame(state);
        let chord = rt
            .state
            .recorder
            .shortcut()
            .cloned()
            .expect("a chord is recorded");
        let words = shortcut_error_message(&ShortcutError::Conflict, Some(&chord));
        assert_eq!(
            rt.state.shortcut_error.as_deref(),
            Some(words.as_str()),
            "the launch failure names the chord"
        );
        press(&mut rt, "shortcut-change");
        assert!(rt.state.recorder.is_recording());
        rt.physical_input(rune::PhysicalInput::Key {
            key: rune::PhysicalKeyCode::KeyM,
            mods: rune::Mods {
                ctrl: true,
                alt: true,
                ..rune::Mods::default()
            },
            pressed: true,
            repeat: false,
            text: None,
            consumed_mods: Default::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.recorder.is_recording());
        assert!(
            rt.state.shortcut_error.is_none(),
            "a retried chord clears the warning"
        );
        assert!(
            keys.registered.load(Ordering::Relaxed),
            "the same chord was registered again"
        );
        assert_eq!(rt.state.saved.shortcut.as_deref(), Some("ctrl+alt+m"));
        assert_eq!(
            rt.state.store().settings().shortcut.as_deref(),
            Some("ctrl+alt+m")
        );
    }

    #[test]
    fn a_chord_the_file_cannot_keep_is_given_back_to_the_desktop() {
        let keys = Arc::new(RefusingKeys::new());
        let store = Memory::default().failing_save("the disk is full");
        let state = Ui::new(
            Box::new(store),
            keys.clone(),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        );
        let mut rt = frame(state);
        let before = rt
            .state
            .recorder
            .shortcut()
            .cloned()
            .expect("a chord is set");
        let saved_before = rt.state.saved.shortcut.clone();
        let next = shortcut::parse("ctrl+alt+shift+j");
        rt.update(|ui, _| {
            let _ = ui.change_shortcut(Some(&next));
        });
        assert_eq!(
            keys.shortcut(),
            before,
            "the desktop is left with the chord the file still holds"
        );
        assert_eq!(
            rt.state.saved.shortcut, saved_before,
            "the file keeps the chord it had"
        );
        let note = rt.state.note.clone().expect("the row says the save failed");
        assert!(note.contains("Could not save"), "{note}");
    }

    #[test]
    fn an_option_only_chord_is_refused_only_on_macos() {
        let chord = shortcut::parse("alt+e");
        assert!(refuse_typing_chord(&chord, true).is_err());
        assert!(
            refuse_typing_chord(&chord, false).is_ok(),
            "option is a normal modifier elsewhere"
        );
        assert!(refuse_typing_chord(&shortcut::parse("alt+super+e"), true).is_ok());
        assert!(refuse_typing_chord(&shortcut::parse("ctrl+alt+m"), true).is_ok());
    }

    #[test]
    fn an_option_only_chord_is_refused_with_what_to_add() {
        let chord = shortcut::parse("alt+e");
        let Err(error) = refuse_typing_chord(&chord, true) else {
            panic!("an option only chord is refused")
        };
        let words = shortcut_words(&error, Some(&chord));
        assert!(words.contains("Add ⌘ or ⌃"), "{words}");
    }

    fn login_ui(store: Memory) -> Ui {
        Ui::new(
            Box::new(store),
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        )
    }

    fn approval() -> crate::login_item::Login {
        crate::login_item::Login {
            on: true,
            note: Some("Approve Mend in System Settings > General > Login Items.".to_string()),
        }
    }

    #[test]
    fn a_login_item_waiting_for_approval_shows_on_with_a_note() {
        let store = Memory::default();
        store.login_switch().set(Some(approval()));
        let state = login_ui(store);
        assert!(state.login_on, "macOS kept the registration");
        assert!(state.login_error.is_none(), "waiting is not an error");
        assert!(state.login_note.is_some(), "the row says what to approve");
        let rt = frame(state);
        assert!(rt.find("login-switch").is_some());
        assert!(alert(&rt, "login").is_none(), "the row shows no error");
    }

    #[test]
    fn turning_off_an_item_waiting_for_approval_unregisters_it() {
        let store = Memory::default();
        let switch = store.login_switch();
        switch.set(Some(approval()));
        let mut state = login_ui(store);
        assert!(state.login_on);
        state.toggle_login(false);
        assert!(!state.login_on, "the switch follows macOS");
        assert!(state.login_note.is_none());
        assert_eq!(
            switch.get(),
            Some(crate::login_item::Login {
                on: false,
                note: None
            })
        );
    }

    #[test]
    fn opening_the_settings_window_rereads_the_login_item() {
        let store = Memory::default();
        let switch = store.login_switch();
        let mut state = login_ui(store);
        assert!(state.login_on);
        switch.set(Some(crate::login_item::Login {
            on: false,
            note: None,
        }));
        state.show(Pane::General);
        assert!(!state.login_on, "the row follows System Settings");
        switch.set(Some(approval()));
        state.show(Pane::General);
        assert!(state.login_on);
        assert!(state.login_note.is_some(), "and says what to approve");
    }

    #[test]
    fn a_later_frame_picks_up_a_login_change_made_meanwhile() {
        let store = Memory::default();
        let switch = store.login_switch();
        let mut rt = frame(login_ui(store));
        assert!(rt.state.login_on);
        switch.set(Some(crate::login_item::Login {
            on: false,
            note: None,
        }));
        rt.frame(LOGIN_TICK);
        assert!(!rt.state.login_on, "a later frame rereads the login item");
    }

    #[test]
    fn the_launch_at_login_row_hides_when_the_desktop_says_no() {
        let store = Memory::default().without_login();
        let state = Ui::new(
            Box::new(store),
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
            Owner::App,
        );
        assert!(!state.login_supported);
        let rt = frame(state);
        assert!(rt.find("login").is_some());
        assert!(rt.find("login-switch").is_none());
    }
}
