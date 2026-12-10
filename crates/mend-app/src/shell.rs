use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use rune::{
    AnyWindowSpec, App, AppHandle, AppSpec, Cx, El, OverlayHandle, RunOptions, Shortcut, Tray,
    TrayEvent, TrayIcon, TrayItem, TraySpec, Tx, WindowSpec, col, run_windows_with, text,
};

use crate::controller::{Controller, Effect, Event};
use crate::native::{HarperRules, PlatformInput, first_launch, saved_settings};
use crate::overlay::{self, Card};
use crate::popup::{Outcome, State};
use crate::settings::{self, Pane, TryLink, Ui};
use crate::shortcut::{self, Keys, Live};
use crate::worker;

const BUSY_TICK: Duration = Duration::from_millis(25);
const IDLE_TICK: Duration = Duration::from_millis(200);
const QUIT_GRACE: Duration = Duration::from_secs(3);
#[cfg(any(target_os = "macos", test))]
const PROBLEM_RECHECK: Duration = Duration::from_secs(3);
const STOPPED: &str = "the checker is not responding, reopen Mend";
#[cfg(target_os = "macos")]
const ICON: u32 = 44;
#[cfg(not(target_os = "macos"))]
const ICON: u32 = 32;

pub struct Shell {
    overlay: Option<OverlayHandle<Card>>,
    controller: Controller,
    press: Sender<Event>,
    jobs: Sender<Effect>,
    inbox: Receiver<Event>,
    tray: Option<Tray>,
    problems: Vec<String>,
    #[cfg(target_os = "macos")]
    problems_checked: Instant,
    app: Option<AppHandle<Shell>>,
    settings: Option<AppHandle<Ui>>,
    started: Instant,
    keys: bool,
    registry: Arc<dyn Keys>,
    tries: TryLink,
    tooltip: Option<String>,
    greeting: bool,
    quitting: Option<Instant>,
    released: bool,
    errors: Vec<String>,
    popup_problem: Option<String>,
}

impl Shell {
    fn build(
        app: Option<AppHandle<Shell>>,
        press: Sender<Event>,
        jobs: Sender<Effect>,
        inbox: Receiver<Event>,
        registry: Arc<dyn Keys>,
        tries: TryLink,
        problems: Vec<String>,
    ) -> Self {
        Shell {
            overlay: None,
            controller: Controller::new(),
            press,
            jobs,
            inbox,
            tray: None,
            problems,
            #[cfg(target_os = "macos")]
            problems_checked: Instant::now(),
            app,
            settings: None,
            started: Instant::now(),
            keys: false,
            registry,
            tries,
            tooltip: None,
            greeting: false,
            quitting: None,
            released: false,
            errors: Vec::new(),
            popup_problem: None,
        }
    }

    fn detached() -> Self {
        let (press, inbox) = channel::<Event>();
        let (jobs, _) = channel::<Effect>();
        Shell::build(
            None,
            press,
            jobs,
            inbox,
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
        )
    }

    pub fn press(&self) -> Sender<Event> {
        self.press.clone()
    }

    pub fn trigger(&mut self) -> bool {
        let changed = self.deliver(Event::Trigger);
        self.wake();
        changed
    }

    fn wake(&self) {
        if let Some(app) = &self.app {
            app.wake();
        }
    }

    fn stop(&self) {
        let Some(app) = &self.app else {
            return;
        };
        #[cfg(target_os = "linux")]
        self.close_settings();
        app.quit();
    }

    #[cfg(target_os = "linux")]
    fn close_settings(&self) {
        let Some(settings) = &self.settings else {
            return;
        };
        if !settings.is_visible() {
            return;
        }
        settings.close();
        let deadline = Instant::now() + Duration::from_secs(1);
        while settings.is_visible() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    fn deliver(&mut self, event: Event) -> bool {
        if let Event::Tried(attempt) = &event {
            self.tries.deliver(attempt.clone());
        }
        if let Event::Released = &event {
            self.released = true;
        }
        let mut changed = false;
        for effect in self.controller.event(event) {
            changed |= self.apply(effect);
        }
        changed
    }

    fn apply(&mut self, effect: Effect) -> bool {
        match effect {
            Effect::Show { state, keys } => self.show(state, keys),
            Effect::Hide => self.hide(),
            Effect::Release => {
                if self.jobs.send(Effect::Release).is_err() {
                    self.released = true;
                }
                false
            }
            work => match self.jobs.send(work) {
                Ok(()) => false,
                Err(_) => self.deliver(Event::Unavailable(STOPPED.to_string())),
            },
        }
    }

    fn show(&mut self, state: State, keys: bool) -> bool {
        let Some(overlay) = self.overlay.clone() else {
            return false;
        };
        #[cfg(target_os = "macos")]
        overlay::place(&overlay);
        let hides = overlay::hides_to_release_keys(keys, self.keys);
        overlay.update(move |card, _| card.state = state);
        if hides {
            return self.hide();
        }
        overlay.show();
        if keys {
            overlay.request_keys();
        } else if self.keys {
            overlay.release_keys();
        }
        self.keys = keys;
        true
    }

    fn hide(&mut self) -> bool {
        let Some(overlay) = self.overlay.clone() else {
            let _ = self.press.send(Event::Hidden);
            return false;
        };
        overlay.release_keys();
        overlay.hide();
        overlay.after_hidden(overlay::hidden);
        self.keys = false;
        true
    }

    fn now(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn interval(&self) -> Duration {
        if self.controller.busy() || self.quitting.is_some() {
            BUSY_TICK
        } else {
            IDLE_TICK
        }
    }

    fn tick(&mut self) -> bool {
        self.install();
        self.refresh_tooltip();
        if self.note_popup() {
            self.refresh_menu();
        }
        #[cfg(target_os = "macos")]
        if self.recheck_problems() {
            self.refresh_menu();
            self.show_problems();
        }
        let mut events: Vec<Event> = Vec::new();
        while let Ok(event) = self.inbox.try_recv() {
            events.push(event);
        }
        events.push(Event::Tick(self.now()));
        let mut changed = false;
        for event in events {
            changed |= self.deliver(event);
        }
        if std::mem::take(&mut self.greeting) {
            self.open_settings(Pane::General);
        }
        if let Some(requested) = self.quitting
            && (self.released || requested.elapsed() >= QUIT_GRACE)
        {
            self.quitting = None;
            self.stop();
        }
        changed
    }

    fn note_popup(&mut self) -> bool {
        let wanted = self
            .overlay
            .as_ref()
            .and_then(|overlay| popup_problem(overlay.availability(), overlay.failure()));
        if wanted == self.popup_problem {
            return false;
        }
        self.popup_problem = wanted;
        true
    }

    #[cfg(target_os = "macos")]
    fn recheck_problems(&mut self) -> bool {
        if !recheck_due(&self.problems, self.problems_checked.elapsed()) {
            return false;
        }
        self.problems_checked = Instant::now();
        let problems = mend_input::problems();
        if problems == self.problems {
            return false;
        }
        self.problems = problems;
        true
    }

    #[cfg(target_os = "macos")]
    fn show_problems(&self) {
        let Some(settings) = &self.settings else {
            return;
        };
        let problems = self.problems.clone();
        settings.update(move |ui, _| ui.problems = problems);
        settings.wake();
    }

    fn refresh_menu(&self) {
        let Some(tray) = &self.tray else {
            return;
        };
        let mut problems = self.problems.clone();
        problems.extend(self.popup_problem.clone());
        tray.set_menu(menu(&problems, &self.errors));
    }

    fn install(&mut self) {
        let errors = match self.registry.install() {
            Ok(()) => Vec::new(),
            Err(message) => vec![format!("check-selection unavailable: {message}")],
        };
        if errors == self.errors {
            return;
        }
        self.errors = errors;
        self.refresh_menu();
    }

    fn refresh_tooltip(&mut self) {
        let shortcut = self.registry.shortcut();
        let wanted = tooltip(&shortcut);
        if self.tooltip.as_deref() == Some(wanted.as_str()) {
            return;
        }
        if let Some(tray) = &self.tray {
            tray.set_tooltip(wanted.clone());
        }
        crate::popup::view::set_chord(&shortcut::chord(&shortcut));
        self.tooltip = Some(wanted);
    }

    fn open_settings(&mut self, pane: Pane) {
        if let Some(settings) = &self.settings {
            open(settings, pane);
        }
    }

    fn quit(&mut self) {
        if self.quitting.is_some() {
            return;
        }
        self.restore();
        if self.controller.reviewing() {
            self.deliver(Event::Outcome(Outcome::Cancel));
        }
        self.quitting = Some(Instant::now());
        self.wake();
    }

    fn restore(&mut self) {
        self.released = self.jobs.send(Effect::Release).is_err();
    }

    fn restore_and_wait(&mut self) {
        if self.quitting.is_none() {
            self.restore();
            self.quitting = Some(Instant::now());
        }
        let deadline = Instant::now() + QUIT_GRACE;
        while !self.released {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            match self.inbox.recv_timeout(left) {
                Ok(Event::Released) => self.released = true,
                Ok(_) => {}
                Err(_) => return,
            }
        }
    }
}

fn view(_: &Shell, _: &mut Cx<Shell>) -> El {
    col()
        .w_full()
        .h_full()
        .padding(24.0)
        .center()
        .child(text(format!("Mend is in the {}", place())))
}

fn place() -> &'static str {
    if cfg!(target_os = "macos") {
        "menu bar"
    } else {
        "tray"
    }
}

fn poll(shell: &mut Shell, _t: f64, tx: &mut Tx) -> bool {
    let changed = shell.tick();
    tx.wake_after(shell.interval());
    changed
}

fn tooltip(shortcut: &Shortcut) -> String {
    format!(
        "Mend: select text, then press {}",
        shortcut::chord(shortcut)
    )
}

fn popup_problem(availability: rune::Availability, failure: Option<String>) -> Option<String> {
    if availability != rune::Availability::Unavailable {
        return None;
    }
    Some(match failure {
        Some(reason) => format!("the review popup could not open: {reason}"),
        None => "the review popup could not open: no window could be shown".to_string(),
    })
}

#[cfg(any(target_os = "macos", test))]
fn recheck_due(warnings: &[String], since: Duration) -> bool {
    !warnings.is_empty() && since >= PROBLEM_RECHECK
}

fn reopened(shell: &mut Shell, _visible: bool, _tx: &mut Tx) -> bool {
    shell.open_settings(Pane::General);
    true
}

fn quit_hook(shell: &mut Shell, _tx: &mut Tx) {
    shell.restore_and_wait();
    #[cfg(target_os = "windows")]
    gpu::disarm();
}

pub fn window(problems: Vec<String>) -> AnyWindowSpec {
    #[cfg(target_os = "windows")]
    gpu::watch();
    let mut app = App::new(AppSpec {
        poll: Some(poll),
        ..AppSpec::new("Mend", (360.0, 200.0), Shell::detached, view)
    });
    let handle = app.handle();
    let (press, inbox) = channel::<Event>();
    let jobs = worker::spawn(PlatformInput::new(), HarperRules::new, press.clone());
    let tries = TryLink::live(jobs.clone());
    let accelerator = saved_settings()
        .shortcut
        .unwrap_or_else(|| shortcut::DEFAULT.to_string());
    let registry: Arc<dyn Keys> = Arc::new(Live::new(
        handle.clone(),
        press.clone(),
        shortcut::parse(&accelerator),
    ));
    let mut ui = Ui::new(
        Box::new(settings::Disk),
        registry.clone(),
        tries.clone(),
        problems.clone(),
        shortcut::owner(),
    );
    let quitting = handle.clone();
    ui.on_quit(move || {
        quitting.update(|shell, _| shell.quit());
        quitting.wake();
    });
    let (window, _) = app.window(settings_window(ui));
    let chord = shortcut::parse(&accelerator);
    let tip = tooltip(&chord);
    crate::popup::view::set_chord(&shortcut::chord(&chord));
    let mut shell = Shell::build(
        Some(handle.clone()),
        press.clone(),
        jobs,
        inbox,
        registry,
        tries,
        problems.clone(),
    );
    shell.settings = Some(window.clone());
    shell.greeting = first_launch();
    shell.tooltip = Some(tip.clone());
    match tray(handle.clone(), press, window, &problems, tip) {
        Ok(tray) => shell.tray = Some(tray),
        Err(error) => eprintln!("mend: the {} icon is unavailable: {error}", place()),
    }
    #[cfg(target_os = "linux")]
    if let Err(error) = crate::login_item::tidy() {
        eprintln!("mend: {error}");
    }
    let card = app.overlay(overlay::spec(), Card::new(shell.press()));
    handle.update(move |shell, _| shell.overlay = Some(card));
    handle.update(|_, tx| tx.wake_after(BUSY_TICK));
    let app = app
        .windowless()
        .on_reopen(reopened)
        .on_quit(quit_hook)
        .init(move || shell);
    WindowSpec::from_app("mend", app).boxed()
}

#[cfg(any(target_os = "macos", test))]
const COLLECTION_MOVE_TO_ACTIVE_SPACE: usize = 1 << 1;
#[cfg(any(target_os = "macos", test))]
const COLLECTION_MANAGED: usize = 1 << 2;
#[cfg(any(target_os = "macos", test))]
const COLLECTION_PARTICIPATES_IN_CYCLE: usize = 1 << 5;
#[cfg(any(target_os = "macos", test))]
const COLLECTION_FULL_SCREEN_AUXILIARY: usize = 1 << 8;

#[cfg(any(target_os = "macos", test))]
const SETTINGS_COLLECTION_BEHAVIOR: usize = COLLECTION_MOVE_TO_ACTIVE_SPACE
    | COLLECTION_MANAGED
    | COLLECTION_PARTICIPATES_IN_CYCLE
    | COLLECTION_FULL_SCREEN_AUXILIARY;

#[cfg(target_os = "macos")]
fn settings_window(ui: Ui) -> WindowSpec<Ui> {
    settings::window_spec(ui).macos_window(
        rune::MacWindowOptions::default().collection_behavior(SETTINGS_COLLECTION_BEHAVIOR),
    )
}

#[cfg(not(target_os = "macos"))]
fn settings_window(ui: Ui) -> WindowSpec<Ui> {
    settings::window_spec(ui)
}

pub fn run(problems: Vec<String>) {
    #[cfg(target_os = "windows")]
    gpu::choose();
    run_windows_with(RunOptions { accessory: true }, move |_| {
        vec![window(problems.clone())]
    });
}

fn tray(
    handle: AppHandle<Shell>,
    press: Sender<Event>,
    settings: AppHandle<Ui>,
    problems: &[String],
    tooltip: String,
) -> Result<Tray, rune::TrayError> {
    let spec = TraySpec::new("dev.mend.app", "Mend", icon())
        .tooltip(tooltip)
        .menu(menu(problems, &[]));
    let check = handle.clone();
    let general = settings.clone();
    let writing = settings.clone();
    let quit = handle;
    Tray::new(spec, move |event| match event {
        TrayEvent::Menu(id) => match id.as_str() {
            "check" => {
                let _ = press.send(Event::Trigger);
                check.wake();
            }
            "settings" => open(&general, Pane::General),
            "try" => open(&writing, Pane::Writing),
            "quit" => {
                quit.update(|shell, _| shell.quit());
                quit.wake();
            }
            _ => {}
        },
        TrayEvent::Activate { token } => match token {
            Some(token) => settings.activate(token),
            None => settings.open(),
        },
        _ => {}
    })
}

fn open(ui: &AppHandle<Ui>, pane: Pane) {
    ui.update(move |ui, _| ui.show(pane));
    ui.open();
}

fn menu(problems: &[String], errors: &[String]) -> Vec<TrayItem> {
    let mut items = vec![
        TrayItem::action("check", "Check selection"),
        TrayItem::action("try", "Try Mend"),
        TrayItem::action("settings", "Settings"),
    ];
    if !errors.is_empty() || !problems.is_empty() {
        items.push(TrayItem::Separator);
    }
    for (n, error) in errors.iter().enumerate() {
        items.push(TrayItem::action(format!("shortcut-{n}"), error.clone()).enabled(false));
    }
    for (n, problem) in problems.iter().enumerate() {
        items.push(TrayItem::action(format!("problem-{n}"), problem.clone()).enabled(false));
    }
    items.push(TrayItem::Separator);
    items.push(TrayItem::action("quit", "Quit"));
    items
}

fn icon() -> TrayIcon {
    #[cfg(target_os = "windows")]
    let ink = if taskbar::is_light() { 0 } else { 255 };
    #[cfg(not(target_os = "windows"))]
    let ink = 255;
    TrayIcon::rgba(ICON, ICON, icon_pixels(ICON, ink)).template(true)
}

pub fn icon_pixels(size: u32, ink: u8) -> Vec<u8> {
    crate::brand::tray_pixels(size, ink)
}

#[cfg(target_os = "windows")]
mod taskbar {
    use std::ptr;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_READ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    const THEME: &str = "SystemUsesLightTheme";

    pub fn is_light() -> bool {
        read(PERSONALIZE, THEME).is_some_and(|light| light != 0)
    }

    fn read(subkey: &str, name: &str) -> Option<u32> {
        let subkey = wide(subkey);
        let mut key = ptr::null_mut();
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut key) };
        if status != ERROR_SUCCESS {
            return None;
        }
        let name = wide(name);
        let mut kind: REG_VALUE_TYPE = 0;
        let mut value = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                ptr::null(),
                &mut kind,
                (&raw mut value).cast::<u8>(),
                &mut size,
            )
        };
        unsafe { RegCloseKey(key) };
        (status == ERROR_SUCCESS && size as usize == std::mem::size_of::<u32>()).then_some(value)
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(target_os = "windows")]
mod gpu {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};

    const BUILD: &str = env!("CARGO_PKG_VERSION");
    const POWER_PREF: &str = "WGPU_POWER_PREF";
    const ADAPTER: &str = "WGPU_ADAPTER_NAME";
    const MARKER: &str = "gpu-draw.pending";

    static FALLBACK: AtomicBool = AtomicBool::new(false);
    static SETTLED: AtomicBool = AtomicBool::new(false);
    static ARMED: AtomicBool = AtomicBool::new(false);

    fn marker() -> Option<PathBuf> {
        Some(mend_core::settings::default_path()?.parent()?.join(MARKER))
    }

    pub fn choose() {
        let Some(path) = marker() else {
            return;
        };
        let last = std::fs::read_to_string(&path).ok();
        if outdated(last.as_deref()) {
            let _ = std::fs::remove_file(&path);
            return;
        }
        if !falls_back(last.as_deref(), adapter_chosen()) {
            return;
        }
        unsafe { std::env::set_var(POWER_PREF, "high") };
        FALLBACK.store(true, Ordering::Relaxed);
    }

    fn adapter_chosen() -> bool {
        std::env::var_os(POWER_PREF).is_some() || std::env::var_os(ADAPTER).is_some()
    }

    fn outdated(last: Option<&str>) -> bool {
        last.is_some_and(|last| last != BUILD)
    }

    fn falls_back(last: Option<&str>, adapter_chosen: bool) -> bool {
        last == Some(BUILD) && !adapter_chosen
    }

    pub fn watch() {
        if FALLBACK.load(Ordering::Relaxed) {
            SETTLED.store(true, Ordering::Relaxed);
            eprintln!(
                "mend: a previous launch stopped before it drew, so this one draws on the high-performance GPU"
            );
            return;
        }
        rune::on_gpu(|event| match event {
            rune::GpuEvent::Starting => arm(),
            rune::GpuEvent::Drew => disarm(),
        });
    }

    fn arm() {
        if ARMED.swap(true, Ordering::Relaxed) || SETTLED.load(Ordering::Relaxed) {
            return;
        }
        let Some(path) = marker() else {
            SETTLED.store(true, Ordering::Relaxed);
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&path, BUILD).is_err() {
            SETTLED.store(true, Ordering::Relaxed);
        }
    }

    pub fn disarm() {
        if SETTLED.swap(true, Ordering::Relaxed) {
            return;
        }
        if let Some(path) = marker() {
            let _ = std::fs::remove_file(path);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_marker_of_this_build_asks_for_the_other_gpu() {
            assert!(falls_back(Some(BUILD), false));
            assert!(
                !falls_back(Some(BUILD), true),
                "the person's own choice wins"
            );
            assert!(!falls_back(None, false), "a launch that never drew");
            assert!(
                !falls_back(Some("0.0.9"), false),
                "another build's marker is not ours"
            );
        }

        #[test]
        fn a_marker_of_another_build_is_cleared_and_tried_again() {
            assert!(outdated(Some("0.0.9")));
            assert!(!outdated(Some(BUILD)));
            assert!(!outdated(None));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::ERROR_CARD_MS;

    fn quiet() -> (Shell, Receiver<Effect>) {
        let (press, inbox) = channel::<Event>();
        let (jobs, effects) = channel::<Effect>();
        let shell = Shell::build(
            None,
            press,
            jobs,
            inbox,
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
        );
        (shell, effects)
    }

    #[test]
    fn the_menu_lists_the_actions_and_the_problems() {
        let items = menu(&["the primary selection is unavailable".to_string()], &[]);
        let labels: Vec<&str> = items
            .iter()
            .map(|item| match item {
                TrayItem::Action { label, .. } => label.as_str(),
                _ => "---",
            })
            .collect();
        assert_eq!(
            labels,
            [
                "Check selection",
                "Try Mend",
                "Settings",
                "---",
                "the primary selection is unavailable",
                "---",
                "Quit"
            ]
        );
        assert!(matches!(items[4], TrayItem::Action { enabled: false, .. }));
        assert!(matches!(items[1], TrayItem::Action { enabled: true, .. }));
    }

    #[test]
    fn the_shortcut_errors_sit_above_the_problems() {
        let items = menu(&[], &["ctrl+alt+m unavailable: already in use".to_string()]);
        assert_eq!(items.len(), 7);
        assert!(matches!(&items[4], TrayItem::Action { id, .. } if id == "shortcut-0"));
        assert!(matches!(items[5], TrayItem::Separator));
        assert!(matches!(&items[6], TrayItem::Action { id, .. } if id == "quit"));
    }

    #[test]
    fn a_popup_that_could_not_open_says_why() {
        use rune::Availability;
        assert_eq!(popup_problem(Availability::Available, None), None);
        assert_eq!(popup_problem(Availability::Unknown, None), None);
        let refused = popup_problem(
            Availability::Unavailable,
            Some("no layer-shell".to_string()),
        )
        .expect("an unavailable popup is a problem");
        assert!(refused.contains("no layer-shell"), "{refused}");
        let silent = popup_problem(Availability::Unavailable, None).expect("a problem");
        assert!(silent.contains("window"), "{silent}");
    }

    #[test]
    fn the_tray_icon_draws_the_highlight_and_caret_mark() {
        let pixels = icon_pixels(32, 255);
        assert_eq!(pixels.len() as u32, 32 * 32 * 4);
        let alpha = |x: u32, y: u32| pixels[((y * 32 + x) * 4 + 3) as usize];
        assert_eq!(alpha(0, 0), 0, "the corner stays clear");
        assert!(alpha(5, 16) > 200, "the left highlight block is solid");
        assert_eq!(alpha(7, 16), 0, "the gap left of the caret stays clear");
        assert!(
            alpha(9, 5) > 200 && alpha(9, 27) > 200,
            "the caret extends above and below the highlight block"
        );
        assert!(alpha(11, 16) < 40, "the gap right of the caret stays clear");
        assert!(alpha(20, 16) > 200, "the right highlight block is solid");
    }

    #[test]
    fn the_menu_bar_icon_is_drawn_for_a_retina_bar() {
        let pixels = icon_pixels(ICON, 255);
        assert_eq!(pixels.len() as u32, ICON * ICON * 4);
        #[cfg(target_os = "macos")]
        assert_eq!(ICON, 44, "22 points at 2x");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(ICON, 32);
    }

    #[test]
    fn a_light_taskbar_gets_the_same_mark_in_black() {
        let dark = icon_pixels(ICON, 255);
        let light = icon_pixels(ICON, 0);
        assert_eq!(light.len(), dark.len());
        for (shown, mark) in light.as_chunks::<4>().0.iter().zip(dark.as_chunks::<4>().0) {
            assert_eq!(&shown[..3], &[0, 0, 0], "white would vanish on it");
            assert_eq!(shown[3], mark[3], "the shape is the same");
        }
    }

    #[test]
    fn the_greeting_names_the_place_the_icon_lives() {
        let line = format!("Mend is in the {}", place());
        #[cfg(target_os = "macos")]
        assert_eq!(line, "Mend is in the menu bar");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(line, "Mend is in the tray");
    }

    #[test]
    fn a_warning_is_asked_about_again_only_while_it_lasts() {
        let warning = vec!["Mend needs Accessibility access".to_string()];
        assert!(
            !recheck_due(&warning, Duration::ZERO),
            "the menu is not rebuilt on every tick"
        );
        assert!(
            recheck_due(&warning, PROBLEM_RECHECK),
            "a warning the user may have granted is re-read"
        );
        assert!(
            !recheck_due(&[], Duration::from_secs(60)),
            "a clean start costs no permission calls"
        );
    }

    #[test]
    fn the_settings_window_stays_managed_and_follows_the_active_space() {
        assert_eq!(
            COLLECTION_MOVE_TO_ACTIVE_SPACE, 2,
            "NSWindowCollectionBehaviorMoveToActiveSpace"
        );
        assert_eq!(COLLECTION_MANAGED, 4, "NSWindowCollectionBehaviorManaged");
        assert_eq!(
            COLLECTION_PARTICIPATES_IN_CYCLE, 32,
            "NSWindowCollectionBehaviorParticipatesInCycle"
        );
        assert_eq!(
            COLLECTION_FULL_SCREEN_AUXILIARY, 256,
            "NSWindowCollectionBehaviorFullScreenAuxiliary"
        );
        assert_eq!(
            SETTINGS_COLLECTION_BEHAVIOR, 294,
            "a managed window that follows the user onto a full-screen Space"
        );
    }

    #[test]
    fn the_tooltip_names_the_chord_the_user_presses() {
        let text = tooltip(&shortcut::parse("ctrl+alt+j"));
        assert_eq!(
            text,
            format!(
                "Mend: select text, then press {}",
                shortcut::chord(&shortcut::parse("ctrl+alt+j"))
            )
        );
        if !cfg!(target_os = "macos") {
            assert_eq!(text, "Mend: select text, then press Ctrl+Alt+J");
        }
    }

    #[test]
    fn quitting_a_review_releases_the_clipboard_before_the_process_ends() {
        let (mut shell, effects) = quiet();
        shell.deliver(Event::Trigger);
        let session = shell.controller.session();
        shell.deliver(Event::Captured(session, Ok("I apreciate it".to_string())));
        shell.deliver(Event::Checked(
            session,
            crate::fake::issues("I apreciate it"),
        ));
        assert!(shell.controller.reviewing(), "a review is open");
        shell.quit();
        let mut asked: Vec<Effect> = Vec::new();
        while let Ok(effect) = effects.try_recv() {
            asked.push(effect);
        }
        let last = asked
            .iter()
            .rev()
            .find(|effect| !matches!(effect, Effect::Record(_)));
        assert_eq!(last, Some(&Effect::Release), "{asked:?}");
        assert!(shell.quitting.is_some(), "the quit waits for the release");
        assert_eq!(
            shell.interval(),
            BUSY_TICK,
            "the wait is polled at the busy interval"
        );
    }

    #[test]
    fn a_second_quit_keeps_the_first_wait() {
        let (mut shell, _effects) = quiet();
        shell.quit();
        let first = shell.quitting;
        shell.quit();
        assert_eq!(shell.quitting, first, "the wait does not restart");
    }

    #[test]
    fn the_quit_waits_for_the_worker_to_acknowledge_the_release() {
        let (mut shell, _effects) = quiet();
        shell.quit();
        shell.tick();
        assert!(
            shell.quitting.is_some(),
            "an unacknowledged release holds the quit"
        );
        shell.deliver(Event::Released);
        shell.tick();
        assert!(
            shell.quitting.is_none(),
            "the acknowledgement lets the quit go"
        );
    }

    #[test]
    fn a_release_that_never_answers_still_lets_the_quit_go() {
        let (mut shell, _effects) = quiet();
        shell.quit();
        shell.quitting = Instant::now().checked_sub(QUIT_GRACE);
        shell.tick();
        assert!(shell.quitting.is_none(), "the wait is capped");
    }

    #[test]
    fn an_os_quit_restores_the_clipboard_before_the_process_ends() {
        let (mut shell, effects) = quiet();
        let press = shell.press();
        let ack = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            let _ = press.send(Event::Released);
        });
        shell.restore_and_wait();
        ack.join().expect("the acknowledgement thread ends");
        assert!(shell.released, "the quit waited for the release");
        let mut asked: Vec<Effect> = Vec::new();
        while let Ok(effect) = effects.try_recv() {
            asked.push(effect);
        }
        assert_eq!(
            asked,
            [Effect::Release],
            "the clipboard is put back on any quit"
        );
    }

    #[test]
    fn a_worker_that_is_gone_says_so_instead_of_dropping_the_job() {
        let (press, inbox) = channel::<Event>();
        let (jobs, effects) = channel::<Effect>();
        drop(effects);
        let mut shell = Shell::build(
            None,
            press,
            jobs,
            inbox,
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
        );
        shell.deliver(Event::Trigger);
        assert_eq!(shell.controller.problem(), Some(STOPPED));
    }

    #[test]
    fn a_shell_without_a_window_handle_still_ticks() {
        let mut shell = Shell::detached();
        assert!(!shell.tick(), "an unwired shell has nothing to show");
        assert_eq!(shell.interval(), IDLE_TICK);
    }

    #[test]
    fn a_release_for_a_worker_that_is_gone_is_not_a_new_failure() {
        let (press, inbox) = channel::<Event>();
        let (jobs, effects) = channel::<Effect>();
        drop(effects);
        let mut shell = Shell::build(
            None,
            press,
            jobs,
            inbox,
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
        );
        assert!(!shell.apply(Effect::Release));
        assert_eq!(
            shell.controller.problem(),
            None,
            "nothing can be held by a worker that is gone, so nothing failed"
        );
        assert!(
            shell.released,
            "the quit does not wait for an answer that cannot come"
        );
    }

    #[test]
    fn a_gone_worker_shows_the_error_card_once() {
        let (press, inbox) = channel::<Event>();
        let (jobs, effects) = channel::<Effect>();
        drop(effects);
        let mut shell = Shell::build(
            None,
            press,
            jobs,
            inbox,
            Arc::new(shortcut::Fixed::default()),
            TryLink::detached(),
            Vec::new(),
        );
        shell.deliver(Event::Trigger);
        assert_eq!(shell.controller.problem(), Some(STOPPED));
        shell.deliver(Event::Tick(ERROR_CARD_MS));
        shell.deliver(Event::Hidden);
        assert!(
            shell.controller.problem().is_some() && !shell.controller.busy(),
            "the card ends instead of being shown again"
        );
    }
}
