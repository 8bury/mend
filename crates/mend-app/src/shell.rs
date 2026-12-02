use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use rune::{
    AnyWindowSpec, App, AppHandle, AppSpec, Cx, El, OverlayHandle, RunOptions, Tray, TrayEvent,
    TrayIcon, TrayItem, TraySpec, Tx, WindowSpec, col, run_windows_with, text,
};

use crate::controller::{Controller, Effect, Event};
use crate::native::{HarperRules, PlatformInput, saved_settings};
use crate::overlay::{self, Card};
use crate::popup::State;
use crate::settings::{self, Pane, TryLink, Ui};
use crate::shortcut::{self, Keys, Live};
use crate::worker;

const BUSY_TICK: Duration = Duration::from_millis(25);
const IDLE_TICK: Duration = Duration::from_millis(200);
const ICON: u32 = 32;

pub struct Shell {
    overlay: Option<OverlayHandle<Card>>,
    controller: Controller,
    press: Sender<Event>,
    jobs: Sender<Effect>,
    inbox: Receiver<Event>,
    tray: Option<Tray>,
    problems: Vec<String>,
    app: AppHandle<Shell>,
    started: Instant,
    keys: bool,
    registry: Arc<dyn Keys>,
    tries: TryLink,
    installed: bool,
    errors: Vec<String>,
}

impl Shell {
    fn new(
        app: AppHandle<Shell>,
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
            app,
            started: Instant::now(),
            keys: false,
            registry,
            tries,
            installed: false,
            errors: Vec::new(),
        }
    }

    pub fn press(&self) -> Sender<Event> {
        self.press.clone()
    }

    pub fn trigger(&mut self) -> bool {
        let changed = self.deliver(Event::Trigger);
        self.app.wake();
        changed
    }

    fn deliver(&mut self, event: Event) -> bool {
        if let Event::Tried(attempt) = &event {
            self.tries.deliver(attempt.clone());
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
            work => {
                let _ = self.jobs.send(work);
                false
            }
        }
    }

    fn show(&mut self, state: State, keys: bool) -> bool {
        let Some(overlay) = self.overlay.clone() else {
            return false;
        };
        overlay.update(move |card, _| card.state = state);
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
        if self.controller.busy() {
            BUSY_TICK
        } else {
            IDLE_TICK
        }
    }

    fn tick(&mut self) -> bool {
        if !self.installed {
            self.installed = true;
            self.install();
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
        changed
    }

    fn install(&mut self) {
        if let Err(message) = self.registry.install() {
            self.errors = vec![format!("check-selection unavailable: {message}")];
            if let Some(tray) = &self.tray {
                tray.set_menu(menu(&self.problems, &self.errors));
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
        .child(text("Mend is in the tray"))
}

fn placeholder() -> Shell {
    panic!("mend builds its shell through App::init")
}

fn poll(shell: &mut Shell, _t: f64, tx: &mut Tx) -> bool {
    let changed = shell.tick();
    tx.wake_after(shell.interval());
    changed
}

pub fn window(problems: Vec<String>) -> AnyWindowSpec {
    let mut app = App::new(AppSpec {
        poll: Some(poll),
        ..AppSpec::new("Mend", (360.0, 200.0), placeholder, view)
    });
    let handle = app.handle();
    let (press, inbox) = channel::<Event>();
    let jobs = worker::spawn(PlatformInput, HarperRules::new, press.clone());
    let tries = TryLink::live(jobs.clone());
    let accelerator = saved_settings()
        .shortcut
        .unwrap_or_else(|| shortcut::DEFAULT.to_string());
    let registry: Arc<dyn Keys> = Arc::new(Live::new(
        handle.clone(),
        press.clone(),
        shortcut::parse(&accelerator),
    ));
    let ui = Ui::new(
        Box::new(settings::Disk),
        registry.clone(),
        tries.clone(),
        problems.clone(),
        shortcut::owner(),
    );
    let (window, _) = app.window(settings::window_spec(ui));
    let mut shell = Shell::new(
        handle.clone(),
        press.clone(),
        jobs,
        inbox,
        registry,
        tries,
        problems.clone(),
    );
    match tray(handle.clone(), press, window, &problems, &accelerator) {
        Ok(tray) => shell.tray = Some(tray),
        Err(error) => eprintln!("mend: the tray icon is unavailable: {error}"),
    }
    let card = app.overlay(overlay::spec(), Card::new(shell.press()));
    handle.update(move |shell, _| shell.overlay = Some(card));
    handle.update(|_, tx| tx.wake_after(BUSY_TICK));
    let app = app.windowless().init(move || shell);
    WindowSpec::from_app("mend", app).boxed()
}

pub fn run(problems: Vec<String>) {
    run_windows_with(RunOptions { accessory: true }, move |_| {
        vec![window(problems.clone())]
    });
}

fn tray(
    handle: AppHandle<Shell>,
    press: Sender<Event>,
    settings: AppHandle<Ui>,
    problems: &[String],
    accelerator: &str,
) -> Result<Tray, rune::TrayError> {
    let tooltip = format!("Mend: select text, then press {accelerator}");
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
            "quit" => quit.quit(),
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
    TrayIcon::rgba(ICON, ICON, icon_pixels(ICON)).template(true)
}

pub fn icon_pixels(size: u32) -> Vec<u8> {
    const THICK: f32 = 2.1;
    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    let centre = (size as f32 - 1.0) / 2.0;
    let radius = centre - 1.0;
    for y in 0..size {
        for x in 0..size {
            let (px, py) = (x as f32, y as f32);
            let (dx, dy) = (px - centre, py - centre);
            let disc = (radius + 1.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            let tick = tick_distance(px, py, size as f32).min(THICK);
            let alpha = disc * (tick / THICK);
            rgba.extend_from_slice(&[255, 255, 255, (alpha * 255.0) as u8]);
        }
    }
    rgba
}

fn tick_distance(x: f32, y: f32, size: f32) -> f32 {
    let a = (size * 0.3, size * 0.52);
    let b = (size * 0.44, size * 0.66);
    let c = (size * 0.72, size * 0.34);
    segment(x, y, a, b).min(segment(x, y, b, c))
}

fn segment(x: f32, y: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 {
        0.0
    } else {
        (((x - a.0) * dx + (y - a.1) * dy) / length).clamp(0.0, 1.0)
    };
    let (px, py) = (a.0 + t * dx, a.1 + t * dy);
    ((x - px).powi(2) + (y - py).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_tray_icon_draws_a_check_inside_a_disc() {
        let pixels = icon_pixels(ICON);
        assert_eq!(pixels.len() as u32, ICON * ICON * 4);
        let alpha = |x: u32, y: u32| pixels[((y * ICON + x) * 4 + 3) as usize];
        assert!(alpha(16, 2) > 200, "the disc is solid at the top");
        assert_eq!(alpha(0, 0), 0, "the corner stays clear");
        assert!(
            alpha(16, 19) < alpha(16, 12),
            "the check is cut out of the disc"
        );
    }
}
