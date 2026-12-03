use std::ffi::OsStr;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use x11_clipboard::Clipboard;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, KeyButMask};
use x11rb::protocol::xtest;
use x11rb::rust_connection::RustConnection;

use crate::Error;
use crate::job::{
    CLIPBOARD_RESTORE_DELAY, MODIFIER_WAIT_LIMIT, put_back_after_paste, wait_for_modifiers, warn,
};
use crate::linux::clipboard::{self, Selection, Snapshot};
use crate::linux::focus;
use crate::linux::modifiers;
use crate::linux::portal;
use crate::linux::remote_desktop::{self, RemoteDesktop};
use crate::linux::session;
use crate::linux::session::Session;
use crate::terminal;

const KEY_PRESS: u8 = 2;
const KEY_RELEASE: u8 = 3;

const XK_A: u32 = 0x61;
const XK_C: u32 = 0x63;
const XK_V: u32 = 0x76;
const XK_CONTROL_L: u32 = 0xffe3;
const XK_SHIFT_L: u32 = 0xffe1;

const EVDEV_KEY_A: usize = 30;
const EVDEV_KEY_C: usize = 46;
const EVDEV_KEY_V: usize = 47;

const EVDEV_OFFSET: u8 = 8;

const HELPER_TIMEOUT: Duration = Duration::from_secs(3);
const STDERR_LIMIT: usize = 300;
const PORTAL_FOCUS_SETTLE: Duration = Duration::from_millis(250);
const PORTAL_CLIPBOARD_SETTLE: Duration = Duration::from_millis(150);
const PORTAL_IDLE: Duration = Duration::from_secs(15);
const X11_CLIPBOARD_SETTLE: Duration = Duration::from_millis(60);
const PASTE_SETTLE: Duration = Duration::from_millis(100);

pub(crate) const TEXT_MIME: &str = "text/plain;charset=utf-8";

const WL_COPY: &str = "wl-copy";
const WL_COPY_MISSING: &str = "wl-copy is not installed. Install the wl-clipboard package.";
const WTYPE_MISSING: &str = "wtype is not installed, so Mend cannot send the clipboard shortcut. Install the wtype package.";
const NO_KEY_PATH: &str = "no way to send keys on this desktop: install wtype, or use a desktop with the RemoteDesktop portal";
const NO_DISPLAY: &str = "DISPLAY is unset, so Mend cannot send the copy and paste shortcuts: start Mend from your desktop session, not from a bare shell or a service";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Chord {
    SelectAll,
    Copy,
    Paste,
}

pub(crate) struct Job {
    backend: Backend,
    selection: Selection,
    plan: Option<terminal::Plan>,
    watcher: Option<clipboard::Watcher>,
    settle: Option<Duration>,
}

enum Backend {
    X11(Box<X11Paster>),
    Wayland(WaylandKeys),
}

enum WaylandKeys {
    Wtype,
    Portal(Arc<Mutex<PortalSession>>),
    Unsupported,
}

struct PortalSession {
    session: Option<Box<RemoteDesktop>>,
    last_paste: Instant,
}

fn portal_session() -> Arc<Mutex<PortalSession>> {
    static PORTAL: OnceLock<Arc<Mutex<PortalSession>>> = OnceLock::new();
    PORTAL
        .get_or_init(|| {
            Arc::new(Mutex::new(PortalSession {
                session: None,
                last_paste: Instant::now(),
            }))
        })
        .clone()
}

fn close_when_idle(shared: Weak<Mutex<PortalSession>>) {
    loop {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let wait = {
            let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
            if state.session.is_none() {
                return;
            }
            let idle = state.last_paste.elapsed();
            if idle >= PORTAL_IDLE {
                state.session = None;
                return;
            }
            PORTAL_IDLE - idle
        };
        drop(shared);
        thread::sleep(wait);
    }
}

#[derive(Default)]
struct Pending {
    generation: u64,
    original: Option<Snapshot>,
    pasted: Option<Vec<u8>>,
    posted_at: Option<Instant>,
}

enum Due {
    Restore { original: Snapshot, pasted: Vec<u8> },
    Nothing,
}

static PENDING: OnceLock<Mutex<Pending>> = OnceLock::new();

fn pending_state() -> std::sync::MutexGuard<'static, Pending> {
    PENDING
        .get_or_init(|| Mutex::new(Pending::default()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

impl Pending {
    fn remaining(&self, now: Instant) -> Duration {
        self.posted_at.map_or(Duration::ZERO, |at| {
            (at + PASTE_SETTLE).saturating_duration_since(now)
        })
    }

    fn posted(&mut self, at: Instant) {
        self.posted_at = Some(at);
    }

    fn prepare(
        &mut self,
        original: Option<Snapshot>,
        still_holds: impl FnOnce(&[u8]) -> bool,
        snapshot: impl FnOnce() -> Option<Snapshot>,
    ) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        let pending_before = self.pasted.take().is_some_and(|bytes| still_holds(&bytes));
        if let Some(original) = original {
            self.original = Some(original);
        } else if !pending_before {
            self.original = snapshot();
        }
        self.generation
    }

    fn commit(&mut self, text: &str) -> u64 {
        self.pasted = Some(text.as_bytes().to_vec());
        self.generation
    }

    fn clear_pending(&mut self) {
        self.pasted = None;
        self.original = None;
    }

    fn take_pending(&mut self, still_holds: impl FnOnce(&[u8]) -> bool) -> Option<Snapshot> {
        self.generation = self.generation.wrapping_add(1);
        let held = self.pasted.take().is_some_and(|bytes| still_holds(&bytes));
        if held {
            self.original.take()
        } else {
            self.original = None;
            None
        }
    }

    fn supersede(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pasted = None;
        self.original = None;
    }

    fn due(&mut self, generation: u64) -> Due {
        if self.generation != generation {
            return Due::Nothing;
        }
        match (self.pasted.take(), self.original.take()) {
            (Some(pasted), Some(original)) => Due::Restore { original, pasted },
            _ => Due::Nothing,
        }
    }
}

fn wait_for_settle() {
    let remaining = pending_state().remaining(Instant::now());
    if !remaining.is_zero() {
        thread::sleep(remaining);
    }
}

fn still_ours(selection: Selection, bytes: &[u8]) -> bool {
    selection.holds(TEXT_MIME, bytes).unwrap_or(true)
}

fn schedule_restore(selection: Selection, generation: u64) {
    thread::spawn(move || {
        thread::sleep(CLIPBOARD_RESTORE_DELAY);
        let mut pending = pending_state();
        let Due::Restore { original, pasted } = pending.due(generation) else {
            return;
        };
        let holds = selection.holds(TEXT_MIME, &pasted);
        if let Some(problem) = put_back_after_paste(holds, || selection.restore(original)) {
            warn(problem);
        }
    });
}

impl Job {
    pub(crate) fn new() -> Result<Self, Error> {
        let mut job = Self::for_selection(selection())?;
        job.settle = Some(modifiers::SHORTCUT_GRACE);
        Ok(job)
    }

    pub(crate) fn for_selection(selection: Selection) -> Result<Self, Error> {
        let watcher = clipboard::Watcher::start(selection).ok();
        match selection {
            Selection::X11 => Ok(Self {
                backend: Backend::X11(Box::new(X11Paster::new()?)),
                selection,
                plan: None,
                watcher,
                settle: None,
            }),
            Selection::Wayland => Ok(Self {
                backend: Backend::Wayland(wayland_keys()),
                selection,
                plan: None,
                watcher,
                settle: Some(Duration::ZERO),
            }),
        }
    }

    pub(crate) fn selection(&self) -> Selection {
        self.selection
    }

    fn plan(&mut self) -> terminal::Plan {
        if let Some(plan) = self.plan {
            return plan;
        }
        let plan = terminal::plan(focus::focused_app(self.selection).as_deref());
        self.plan = Some(plan);
        plan
    }

    pub(crate) fn begin(&mut self) -> Result<Option<Snapshot>, Error> {
        wait_for_settle();
        let selection = self.selection;
        let mut pending = pending_state();
        if let Some(original) = pending.take_pending(|bytes| still_ours(selection, bytes)) {
            return Ok(Some(original));
        }
        Ok(selection.snapshot().ok())
    }

    pub(crate) fn clear(&mut self) -> Result<(), Error> {
        wait_for_settle();
        if self.selection == Selection::Wayland && clipboard::wayland_without_data_control() {
            self.selection.ensure_restorable()?;
            require_wl_copy()?;
            let mut clear = Command::new(WL_COPY);
            clear.arg("--clear");
            return run_helper(clear, &[], HELPER_TIMEOUT);
        }
        self.selection.restore(Snapshot::Empty)
    }

    pub(crate) fn can_clear(&mut self) -> bool {
        self.selection.restorable()
    }

    pub(crate) fn clipboard_text(&mut self) -> Result<Option<String>, Error> {
        match &self.watcher {
            Some(watcher) => watcher.text(),
            None => self.selection.text(),
        }
    }

    pub(crate) fn generation(&mut self) -> Result<Option<u64>, Error> {
        Ok(self.watcher.as_ref().map(|watcher| watcher.generation()))
    }

    pub(crate) fn select_all(&mut self) -> Result<bool, Error> {
        if !self.plan().select_all {
            return Ok(false);
        }
        self.send_chord(Chord::SelectAll)?;
        Ok(true)
    }

    pub(crate) fn copy_selection(&mut self) -> Result<(), Error> {
        self.send_chord(Chord::Copy)
    }

    pub(crate) fn paste_over(
        &mut self,
        text: &str,
        original: Option<Snapshot>,
    ) -> Result<(), Error> {
        if text.trim().is_empty() {
            return Err(Error::Failed(
                "refusing to paste an empty replacement".into(),
            ));
        }
        let selection = self.selection;
        wait_for_settle();
        let generation = pending_state().prepare(
            original,
            |bytes| still_ours(selection, bytes),
            || selection.snapshot().ok(),
        );
        let result = self
            .copy_text(text)
            .and_then(|()| self.send_chord(Chord::Paste));
        let mut pending = pending_state();
        pending.posted(Instant::now());
        if let Err(error) = result {
            pending.clear_pending();
            return Err(error);
        }
        pending.commit(text);
        drop(pending);
        schedule_restore(selection, generation);
        Ok(())
    }

    pub(crate) fn restore(&mut self, snapshot: Snapshot) -> Result<(), Error> {
        wait_for_settle();
        pending_state().supersede();
        self.selection.restore(snapshot)
    }

    fn copy_text(&mut self, text: &str) -> Result<(), Error> {
        wait_for_settle();
        match &mut self.backend {
            Backend::X11(paster) => paster.copy(text),
            Backend::Wayland(_) => wayland_copy(text),
        }
    }

    fn send_chord(&mut self, chord: Chord) -> Result<(), Error> {
        wait_for_settle();
        let shift = self.plan().shifted && matches!(chord, Chord::Copy | Chord::Paste);
        match &mut self.backend {
            Backend::X11(paster) => paster.chord(chord, shift),
            Backend::Wayland(keys) => {
                if let Some(grace) = self.settle.take() {
                    modifiers::settle(grace)?;
                }
                keys.send(chord, shift)
            }
        }
    }
}

pub(super) fn keep(text: &str) -> Result<(), Error> {
    wait_for_settle();
    pending_state().supersede();
    let selection = selection();
    if prefers_wl_copy(selection, std::env::var_os("PATH").as_deref()) && wayland_copy(text).is_ok()
    {
        return Ok(());
    }
    selection.keep_text(text)
}

fn selection() -> Selection {
    match Session::detect() {
        Session::X11 => Selection::X11,
        Session::Wayland => Selection::Wayland,
    }
}

fn prefers_wl_copy(selection: Selection, path: Option<&OsStr>) -> bool {
    selection == Selection::Wayland && on_path_in(path, WL_COPY)
}

fn wayland_copy(text: &str) -> Result<(), Error> {
    require_wl_copy()?;
    let mut copy = Command::new(WL_COPY);
    copy.args(["--type", TEXT_MIME]);
    run_helper(copy, text.as_bytes(), HELPER_TIMEOUT)
}

fn wayland_keys() -> WaylandKeys {
    if wtype_pastes() {
        WaylandKeys::Wtype
    } else if portal::offers(remote_desktop::INTERFACE) {
        WaylandKeys::Portal(portal_session())
    } else {
        WaylandKeys::Unsupported
    }
}

impl WaylandKeys {
    fn send(&mut self, chord: Chord, shift: bool) -> Result<(), Error> {
        match self {
            Self::Wtype => {
                let mut keys = Command::new("wtype");
                keys.args(chord_keys(chord, shift));
                run_helper(keys, &[], HELPER_TIMEOUT).map_err(|error| {
                    Error::Failed(format!(
                        "wtype could not send the clipboard shortcut: {error}"
                    ))
                })
            }
            Self::Portal(shared) => {
                let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
                if state
                    .session
                    .as_mut()
                    .is_some_and(|session| session.closed())
                {
                    state.session = None;
                }
                let mut settle = if chord == Chord::Paste {
                    PORTAL_CLIPBOARD_SETTLE
                } else {
                    Duration::ZERO
                };
                if state.session.is_none() {
                    let began = Instant::now();
                    let started = RemoteDesktop::start()?;
                    settle = if started.prompted() {
                        PORTAL_FOCUS_SETTLE
                    } else if chord == Chord::Paste {
                        PORTAL_CLIPBOARD_SETTLE.saturating_sub(began.elapsed())
                    } else {
                        Duration::ZERO
                    };
                    if started.restorable() && session::closes_idle_remote_desktop() {
                        let idle = Arc::downgrade(shared);
                        thread::spawn(move || close_when_idle(idle));
                    }
                    state.session = Some(Box::new(started));
                }
                thread::sleep(settle);
                let Some(session) = state.session.as_ref() else {
                    return Err(Error::Failed("the portal session went away".into()));
                };
                let result = session.send(chord, shift);
                state.last_paste = Instant::now();
                if result.is_err() {
                    state.session = None;
                }
                result
            }
            Self::Unsupported => Err(Error::Unsupported(NO_KEY_PATH.into())),
        }
    }
}

pub(crate) fn problems() -> Vec<String> {
    let path = std::env::var_os("PATH");
    let mut found = Vec::new();
    match Session::detect() {
        Session::Wayland => {
            if let Some(problem) = missing_wl_copy(path.as_deref()) {
                found.push(problem.to_owned());
            }
            if let Some(problem) = key_problem(path.as_deref()) {
                found.push(problem.to_owned());
            }
        }
        Session::X11 => {
            if let Some(problem) = x11_problem(std::env::var_os("DISPLAY").as_deref()) {
                found.push(problem.to_owned());
            }
        }
    }
    found
}

fn x11_problem(display: Option<&OsStr>) -> Option<&'static str> {
    display.is_none().then_some(NO_DISPLAY)
}

fn key_problem(path: Option<&OsStr>) -> Option<&'static str> {
    let keyboard = offers_virtual_keyboard();
    if keyboard && !missing_wtype(path) {
        return None;
    }
    key_problem_with(path, keyboard, portal::offers(remote_desktop::INTERFACE))
}

fn key_problem_with(path: Option<&OsStr>, keyboard: bool, portal: bool) -> Option<&'static str> {
    if (keyboard && !missing_wtype(path)) || portal {
        return None;
    }
    if keyboard {
        return Some(WTYPE_MISSING);
    }
    Some(NO_KEY_PATH)
}

fn missing_wl_copy(path: Option<&OsStr>) -> Option<&'static str> {
    (!on_path_in(path, WL_COPY)).then_some(WL_COPY_MISSING)
}

fn missing_wtype(path: Option<&OsStr>) -> bool {
    !on_path_in(path, "wtype")
}

fn require_wl_copy() -> Result<(), Error> {
    match missing_wl_copy(std::env::var_os("PATH").as_deref()) {
        Some(message) => Err(Error::Failed(message.to_owned())),
        None => Ok(()),
    }
}

fn wtype_pastes() -> bool {
    offers_virtual_keyboard() && on_path("wtype")
}

fn offers_virtual_keyboard() -> bool {
    clipboard::offers("zwp_virtual_keyboard_manager_v1")
}

fn on_path(program: &str) -> bool {
    on_path_in(std::env::var_os("PATH").as_deref(), program)
}

fn on_path_in(path: Option<&OsStr>, program: &str) -> bool {
    path.is_some_and(|path| {
        std::env::split_paths(path).any(|dir| {
            std::fs::metadata(dir.join(program))
                .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        })
    })
}

fn chord_keys(chord: Chord, shift: bool) -> Vec<String> {
    let (key, evdev) = match chord {
        Chord::SelectAll => ("a", EVDEV_KEY_A),
        Chord::Copy => ("c", EVDEV_KEY_C),
        Chord::Paste => ("v", EVDEV_KEY_V),
    };
    let mut keys: Vec<String> = (0..evdev - 1)
        .flat_map(|index| ["-p".to_owned(), format!("U{:04X}", 0x2460 + index)])
        .collect();
    keys.extend(["-M".to_owned(), "ctrl".to_owned()]);
    if shift {
        keys.extend(["-M".to_owned(), "shift".to_owned()]);
    }
    keys.extend(["-k".to_owned(), key.to_owned()]);
    if shift {
        keys.extend(["-m".to_owned(), "shift".to_owned()]);
    }
    keys.extend(["-m".to_owned(), "ctrl".to_owned()]);
    keys.extend(["-p".to_owned(), "VoidSymbol".to_owned()]);
    keys
}

fn run_helper(mut command: Command, input: &[u8], timeout: Duration) -> Result<(), Error> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|error| Error::Failed(format!("could not start the paste helper: {error}")))?;
    let process_group = child.id();
    let result = (|| {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::Failed("missing helper stdin".into()))?;
        nonblocking(&stdin)?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error::Failed("missing helper stderr".into()))?;
        nonblocking(&stderr)?;
        let mut complaint = Vec::new();
        let deadline = Instant::now() + timeout;
        let mut remaining = input;
        while !remaining.is_empty() {
            if Instant::now() >= deadline {
                return Err(Error::Failed("paste helper timed out".into()));
            }
            match stdin.write(remaining) {
                Ok(0) => {
                    return Err(Error::Failed(
                        "paste helper stopped reading its input".into(),
                    ));
                }
                Ok(written) => remaining = &remaining[written..],
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    keep_stderr(&mut stderr, &mut complaint);
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(Error::Failed(error.to_string())),
            }
        }
        drop(stdin);
        loop {
            if Instant::now() >= deadline {
                return Err(Error::Failed("paste helper timed out".into()));
            }
            if let Some(status) = child
                .try_wait()
                .map_err(|error| Error::Failed(error.to_string()))?
            {
                keep_stderr(&mut stderr, &mut complaint);
                return if status.success() {
                    Ok(())
                } else {
                    Err(Error::Failed(helper_failure(status, &complaint)))
                };
            }
            keep_stderr(&mut stderr, &mut complaint);
            thread::sleep(Duration::from_millis(10));
        }
    })();
    if result.is_err() {
        unsafe { libc::kill(-(process_group as i32), libc::SIGKILL) };
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn nonblocking(file: &impl AsRawFd) -> Result<(), Error> {
    let fd = file.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(Error::Failed(std::io::Error::last_os_error().to_string()));
    }
    Ok(())
}

fn keep_stderr(stderr: &mut impl Read, complaint: &mut Vec<u8>) {
    let mut buffer = [0u8; 256];
    loop {
        match stderr.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => {
                let room = STDERR_LIMIT.saturating_sub(complaint.len());
                complaint.extend_from_slice(&buffer[..read.min(room)]);
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

fn helper_failure(status: ExitStatus, complaint: &[u8]) -> String {
    let complaint = String::from_utf8_lossy(complaint);
    let complaint = complaint.trim();
    if complaint.is_empty() {
        format!("paste helper failed with {status}")
    } else {
        format!("paste helper failed with {status}: {complaint}")
    }
}

struct X11Paster {
    clipboard: Clipboard,
    connection: RustConnection,
    root: u32,
    control: u8,
    shift: u8,
    v: u8,
    keymap: Keymap,
}

impl Drop for X11Paster {
    fn drop(&mut self) {
        wait_for_settle();
    }
}

impl X11Paster {
    fn new() -> Result<Self, Error> {
        let clipboard = Clipboard::new()
            .map_err(|error| Error::Failed(format!("could not open the X11 clipboard: {error}")))?;
        let (connection, root, keymap) = connect_x11()?;
        Ok(Self {
            clipboard,
            connection,
            root,
            control: keymap.keycode(XK_CONTROL_L)?,
            shift: keymap.keycode(XK_SHIFT_L)?,
            v: keymap.physical(XK_V, EVDEV_KEY_V),
            keymap,
        })
    }

    fn copy(&mut self, text: &str) -> Result<(), Error> {
        let atoms = &self.clipboard.getter.atoms;
        self.clipboard
            .store(atoms.clipboard, atoms.utf8_string, text.as_bytes())
            .map_err(|error| Error::Failed(format!("could not own the X11 clipboard: {error}")))?;
        thread::sleep(X11_CLIPBOARD_SETTLE);
        Ok(())
    }

    fn chord(&mut self, chord: Chord, shift: bool) -> Result<(), Error> {
        self.wait_for_modifier_release()?;
        let key = match chord {
            Chord::SelectAll => self.keymap.physical(XK_A, EVDEV_KEY_A),
            Chord::Copy => self.keymap.physical(XK_C, EVDEV_KEY_C),
            Chord::Paste => self.v,
        };
        let shift = shift.then_some(self.shift);
        let mut keys = vec![(KEY_PRESS, self.control)];
        keys.extend(shift.map(|shift| (KEY_PRESS, shift)));
        keys.extend([(KEY_PRESS, key), (KEY_RELEASE, key)]);
        keys.extend(shift.map(|shift| (KEY_RELEASE, shift)));
        keys.push((KEY_RELEASE, self.control));
        self.send_keys(&keys)
    }

    fn send_keys(&mut self, sequence: &[(u8, u8)]) -> Result<(), Error> {
        let mut pressed = Vec::new();
        let result = (|| {
            for &(type_, key) in sequence {
                if type_ == KEY_PRESS {
                    pressed.push(key);
                }
                xtest::fake_input(&self.connection, type_, key, 0, self.root, 0, 0, 0)?.check()?;
                if type_ == KEY_RELEASE
                    && let Some(index) = pressed.iter().rposition(|held| *held == key)
                {
                    pressed.remove(index);
                }
            }
            self.connection.flush()?;
            Ok(())
        })();
        if let Err(error) = result {
            for key in pressed.into_iter().rev() {
                if let Ok(cookie) =
                    xtest::fake_input(&self.connection, KEY_RELEASE, key, 0, self.root, 0, 0, 0)
                {
                    let _ = cookie.check();
                }
            }
            let _ = self.connection.flush();
            return Err(error);
        }
        Ok(())
    }

    fn wait_for_modifier_release(&self) -> Result<(), Error> {
        wait_for_modifiers(MODIFIER_WAIT_LIMIT, || {
            let mask = self.connection.query_pointer(self.root)?.reply()?.mask;
            let held = mask
                & (KeyButMask::SHIFT | KeyButMask::CONTROL | KeyButMask::MOD1 | KeyButMask::MOD4);
            Ok(held != KeyButMask::default())
        })
    }
}

struct Keymap {
    min: u8,
    symbols_per_keycode: usize,
    symbols: Vec<u32>,
}

impl Keymap {
    fn read(connection: &RustConnection) -> Result<Self, Error> {
        let setup = connection.setup();
        let min = setup.min_keycode;
        let count = setup.max_keycode - min + 1;
        let mapping = connection.get_keyboard_mapping(min, count)?.reply()?;
        Self::from_mapping(min, mapping.keysyms_per_keycode, mapping.keysyms)
    }

    fn from_mapping(min: u8, per_keycode: u8, symbols: Vec<u32>) -> Result<Self, Error> {
        if per_keycode == 0 {
            return Err(Error::Failed(
                "the X11 server sent an empty keyboard map".into(),
            ));
        }
        Ok(Self {
            min,
            symbols_per_keycode: usize::from(per_keycode),
            symbols,
        })
    }

    fn keycode(&self, keysym: u32) -> Result<u8, Error> {
        self.symbols
            .chunks(self.symbols_per_keycode)
            .position(|symbols| symbols.contains(&keysym))
            .map(|index| self.min + index as u8)
            .ok_or_else(|| {
                Error::Failed(format!("the X11 keymap has no key for keysym {keysym:#x}"))
            })
    }

    fn physical(&self, keysym: u32, evdev: usize) -> u8 {
        self.keycode(keysym)
            .unwrap_or_else(|_| (evdev as u8).saturating_add(EVDEV_OFFSET))
    }
}

fn connect_x11() -> Result<(RustConnection, u32, Keymap), Error> {
    let (connection, screen) = RustConnection::connect(None)
        .map_err(|error| Error::Failed(format!("could not connect to X11: {error}")))?;
    let root = connection.setup().roots[screen].root;
    let keymap = Keymap::read(&connection)?;
    Ok((connection, root, keymap))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    fn original() -> Snapshot {
        Snapshot::Wayland {
            formats: vec![(TEXT_MIME.to_owned(), b"before the edit".to_vec())],
            skipped: Vec::new(),
        }
    }

    #[test]
    fn a_lone_paste_never_waits() {
        let pending = Pending::default();
        assert_eq!(pending.remaining(Instant::now()), Duration::ZERO);
    }

    #[test]
    fn a_back_to_back_paste_waits_only_for_what_is_left_of_the_window() {
        let mut pending = Pending::default();
        let posted = Instant::now();
        pending.posted(posted);
        assert_eq!(
            pending.remaining(posted + Duration::from_millis(30)),
            PASTE_SETTLE - Duration::from_millis(30)
        );
        assert_eq!(pending.remaining(posted + PASTE_SETTLE), Duration::ZERO);
    }

    #[test]
    fn the_newest_paste_sets_the_window() {
        let mut pending = Pending::default();
        let first = Instant::now();
        pending.posted(first);
        pending.posted(first + Duration::from_millis(90));
        assert_eq!(
            pending.remaining(first + Duration::from_millis(100)),
            PASTE_SETTLE - Duration::from_millis(10)
        );
    }

    #[test]
    fn the_settle_window_ends_long_before_the_clipboard_comes_back() {
        assert!(PASTE_SETTLE < CLIPBOARD_RESTORE_DELAY);
    }

    fn no_snapshot() -> Option<Snapshot> {
        unreachable!("a paste that already holds an original never snapshots again")
    }

    #[test]
    fn a_capture_that_starts_before_the_restore_adopts_its_original() {
        let expected = original();
        let mut pending = Pending::default();
        pending.prepare(Some(expected.clone()), |_| false, no_snapshot);
        let generation = pending.commit("the fixed text");
        assert_eq!(
            pending.take_pending(|bytes| bytes == b"the fixed text"),
            Some(expected),
            "the clipboard from before the paste comes back, not the paste"
        );
        assert!(
            matches!(pending.due(generation), Due::Nothing),
            "the adopted restore stands down"
        );
    }

    #[test]
    fn a_capture_after_someone_else_copied_snapshots_the_new_clipboard() {
        let mut pending = Pending::default();
        pending.prepare(Some(original()), |_| false, no_snapshot);
        pending.commit("the fixed text");
        assert_eq!(pending.take_pending(|_| false), None);
        assert_eq!(pending.take_pending(|_| true), None);
    }

    #[test]
    fn a_failed_paste_restores_nothing() {
        let mut pending = Pending::default();
        let generation = pending.prepare(Some(original()), |_| false, no_snapshot);
        pending.clear_pending();
        assert!(
            matches!(pending.due(generation), Due::Nothing),
            "whatever reached the clipboard stays there"
        );
    }

    #[test]
    fn a_newer_paste_supersedes_the_scheduled_restore() {
        let mut pending = Pending::default();
        let first = pending.prepare(Some(original()), |_| false, no_snapshot);
        pending.commit("the first fix");
        let second = pending.prepare(
            Some(original()),
            |bytes| bytes == b"the first fix",
            no_snapshot,
        );
        pending.commit("the second fix");
        assert!(matches!(pending.due(first), Due::Nothing));
        assert!(matches!(pending.due(second), Due::Restore { .. }));
    }

    #[test]
    fn a_paste_without_a_readable_clipboard_keeps_the_earlier_original() {
        let expected = original();
        let mut pending = Pending::default();
        pending.prepare(Some(expected.clone()), |_| false, no_snapshot);
        let first = pending.commit("the first fix");
        let second = pending.prepare(None, |bytes| bytes == b"the first fix", no_snapshot);
        pending.commit("the second fix");
        assert!(matches!(pending.due(first), Due::Nothing));
        assert!(matches!(
            pending.due(second),
            Due::Restore { original, .. } if original == expected
        ));
    }

    #[test]
    fn a_paste_whose_capture_could_not_read_the_clipboard_snapshots_afresh() {
        let expected = original();
        let mut pending = Pending::default();
        let generation = pending.prepare(None, |_| false, || Some(expected.clone()));
        pending.commit("the fixed text");
        assert!(
            matches!(
                pending.due(generation),
                Due::Restore { original, .. } if original == expected
            ),
            "the clipboard is read once more when the paste begins"
        );
    }

    #[test]
    fn a_clipboard_no_one_can_read_restores_nothing() {
        let mut pending = Pending::default();
        let generation = pending.prepare(None, |_| false, || None);
        pending.commit("the fixed text");
        assert!(
            matches!(pending.due(generation), Due::Nothing),
            "a second failed read leaves the fixed text on the clipboard"
        );
    }

    #[test]
    fn a_kept_text_stands_down_the_pending_restore() {
        let mut pending = Pending::default();
        pending.prepare(Some(original()), |_| false, no_snapshot);
        let generation = pending.commit("the fixed text");
        pending.supersede();
        assert!(
            matches!(pending.due(generation), Due::Nothing),
            "the kept text is not replaced by the clipboard from before the paste"
        );
    }

    #[test]
    fn helper_failure_is_not_reported_as_a_successful_paste() {
        assert!(run_helper(shell("exit 7"), &[], HELPER_TIMEOUT).is_err());
    }

    #[test]
    fn a_failing_helper_reports_what_it_complained_about() {
        let error = run_helper(
            shell("echo 'wl-copy: cannot open display' >&2\nexit 1"),
            &[],
            HELPER_TIMEOUT,
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("wl-copy: cannot open display"),
            "{message}"
        );
        assert!(message.contains("exit status"), "{message}");
    }

    #[test]
    fn a_helper_that_says_nothing_reports_only_the_failure() {
        let error = run_helper(shell("exit 7"), &[], HELPER_TIMEOUT).unwrap_err();
        assert_eq!(error.to_string(), "paste helper failed with exit status: 7");
        let blank =
            run_helper(shell("printf '  \\n\\n' >&2\nexit 1"), &[], HELPER_TIMEOUT).unwrap_err();
        assert_eq!(blank.to_string(), "paste helper failed with exit status: 1");
    }

    #[test]
    fn a_helper_that_rambles_on_stderr_keeps_its_complaint_short() {
        let script = "i=0\nwhile [ $i -lt 500 ]; do printf 'complaint %s with detail\\n' $i >&2\ni=$((i+1))\ndone\nexit 1";
        let error = run_helper(shell(script), &[], HELPER_TIMEOUT).unwrap_err();
        let message = error.to_string();
        assert!(
            message.len() <= STDERR_LIMIT + 64,
            "{} bytes of stderr in {message}",
            message.len()
        );
        assert!(message.contains("complaint 0"), "{message}");
    }

    #[test]
    fn helper_can_read_a_large_transcript_without_argv_or_files() {
        let text = b"--help\nplain text\n".repeat(32_768);
        let mut command = shell("test \"$(wc -c)\" -eq \"$1\"");
        command.args(["mend-paste-test", &text.len().to_string()]);
        assert!(run_helper(command, &text, HELPER_TIMEOUT).is_ok());
    }

    #[test]
    fn helper_timeout_includes_a_full_stdin_pipe() {
        let start = Instant::now();
        assert!(
            run_helper(
                shell("sleep 10"),
                &vec![b'x'; 1_048_576],
                Duration::from_millis(100),
            )
            .is_err()
        );
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn standard_paste_balances_its_modifiers() {
        let padding = (EVDEV_KEY_V - 1) * 2;
        assert_eq!(
            chord_keys(Chord::Paste, false)[padding..],
            ["-M", "ctrl", "-k", "v", "-m", "ctrl", "-p", "VoidSymbol"]
        );
    }

    fn keymap(keys: &[(u8, u32)]) -> Keymap {
        let min = 8;
        let last = keys.iter().map(|(code, _)| *code).max().unwrap_or(min);
        let mut symbols = vec![0; (usize::from(last) - usize::from(min) + 1) * 2];
        for &(code, keysym) in keys {
            symbols[(usize::from(code) - usize::from(min)) * 2] = keysym;
        }
        Keymap::from_mapping(min, 2, symbols).unwrap()
    }

    #[test]
    fn a_letter_the_layout_lacks_goes_out_on_its_physical_key() {
        let cyrillic = keymap(&[(38, 0x6c6), (54, 0x6d3), (55, 0x6cd)]);
        for (keysym, evdev) in [
            (XK_A, EVDEV_KEY_A),
            (XK_C, EVDEV_KEY_C),
            (XK_V, EVDEV_KEY_V),
        ] {
            assert_eq!(
                cyrillic.physical(keysym, evdev),
                (evdev as u8) + EVDEV_OFFSET,
                "{keysym:#x}"
            );
        }
        assert!(cyrillic.keycode(XK_V).is_err(), "the keysym is absent");
    }

    #[test]
    fn a_letter_the_layout_moves_keeps_the_key_the_layout_gives_it() {
        let dvorak = keymap(&[(38, XK_A), (52, XK_V), (55, 0x6b)]);
        assert_eq!(dvorak.physical(XK_V, EVDEV_KEY_V), 52);
        assert_eq!(dvorak.physical(XK_A, EVDEV_KEY_A), 38);
        assert_eq!(
            dvorak.physical(XK_C, EVDEV_KEY_C),
            (EVDEV_KEY_C as u8) + EVDEV_OFFSET
        );
    }

    #[test]
    fn an_x11_keyboard_map_with_no_symbols_per_key_is_refused() {
        assert!(matches!(
            Keymap::from_mapping(8, 0, Vec::new()),
            Err(Error::Failed(_))
        ));
    }

    #[test]
    fn select_all_and_copy_send_their_keys() {
        for (chord, key, evdev) in [
            (Chord::SelectAll, "a", EVDEV_KEY_A),
            (Chord::Copy, "c", EVDEV_KEY_C),
        ] {
            let args = chord_keys(chord, false);
            assert_eq!(
                args[(evdev - 1) * 2..],
                ["-M", "ctrl", "-k", key, "-m", "ctrl", "-p", "VoidSymbol"]
            );
        }
    }

    #[test]
    fn a_terminal_gets_the_shifted_copy_and_paste_chords() {
        for (chord, key, evdev) in [
            (Chord::Paste, "v", EVDEV_KEY_V),
            (Chord::Copy, "c", EVDEV_KEY_C),
        ] {
            let args = chord_keys(chord, true);
            assert_eq!(
                args[(evdev - 1) * 2..],
                [
                    "-M",
                    "ctrl",
                    "-M",
                    "shift",
                    "-k",
                    key,
                    "-m",
                    "shift",
                    "-m",
                    "ctrl",
                    "-p",
                    "VoidSymbol"
                ]
            );
        }
    }

    #[test]
    fn wtype_sends_each_key_on_its_evdev_code() {
        for (chord, key, evdev) in [
            (Chord::Paste, "v", EVDEV_KEY_V),
            (Chord::SelectAll, "a", EVDEV_KEY_A),
            (Chord::Copy, "c", EVDEV_KEY_C),
        ] {
            let args = chord_keys(chord, false);
            let mut keymap: Vec<&str> = Vec::new();
            for pair in args.windows(2) {
                if matches!(pair[0].as_str(), "-k" | "-p" | "-P")
                    && !keymap.contains(&pair[1].as_str())
                {
                    keymap.push(&pair[1]);
                }
            }
            let position = keymap
                .iter()
                .position(|candidate| *candidate == key)
                .unwrap()
                + 1;
            assert_eq!(position, evdev, "{chord:?}");
            assert_eq!(keymap.last(), Some(&"VoidSymbol"));
        }
    }

    #[test]
    fn an_x11_session_without_a_display_names_the_display() {
        assert_eq!(x11_problem(None), Some(NO_DISPLAY));
        assert_eq!(x11_problem(Some(OsStr::new(":0"))), None);
        assert_eq!(x11_problem(Some(OsStr::new(""))), None);
        assert_ne!(
            NO_DISPLAY, NO_KEY_PATH,
            "a missing DISPLAY is not a missing way to send keys"
        );
    }

    #[test]
    fn a_missing_wl_copy_names_the_package_to_install() {
        let missing = missing_wl_copy(Some(OsStr::new("/mend-test-no-such-directory")));
        assert_eq!(missing, Some(WL_COPY_MISSING));

        let directory =
            std::env::temp_dir().join(format!("mend-paste-path-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let helper = directory.join("wl-copy");
        std::fs::write(&helper, b"").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(missing_wl_copy(Some(directory.as_os_str())), None);

        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            missing_wl_copy(Some(directory.as_os_str())),
            Some(WL_COPY_MISSING)
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn a_desktop_that_offers_the_portal_is_not_warned_about_wtype() {
        let missing = Some(OsStr::new("/mend-test-no-such-directory"));
        assert_eq!(key_problem_with(missing, true, true), None);
        assert_eq!(key_problem_with(missing, false, true), None);
        assert_eq!(key_problem_with(missing, true, false), Some(WTYPE_MISSING));
        assert_eq!(key_problem_with(missing, false, false), Some(NO_KEY_PATH));

        let directory =
            std::env::temp_dir().join(format!("mend-key-problem-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let helper = directory.join("wtype");
        std::fs::write(&helper, b"").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let present = Some(directory.as_os_str());
        assert_eq!(key_problem_with(present, true, false), None);
        assert_eq!(key_problem_with(present, false, false), Some(NO_KEY_PATH));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn a_missing_wtype_is_named() {
        assert!(missing_wtype(Some(OsStr::new(
            "/mend-test-no-such-directory"
        ))));

        let directory =
            std::env::temp_dir().join(format!("mend-wtype-path-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let helper = directory.join("wtype");
        std::fs::write(&helper, b"").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!missing_wtype(Some(directory.as_os_str())));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn a_wayland_keep_goes_through_wl_copy_when_it_is_installed() {
        let directory = std::env::temp_dir().join(format!("mend-keep-path-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let helper = directory.join("wl-copy");
        std::fs::write(&helper, b"").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let present = Some(directory.as_os_str());

        assert!(prefers_wl_copy(Selection::Wayland, present));
        assert!(
            !prefers_wl_copy(Selection::X11, present),
            "an X11 clipboard never goes through wl-copy"
        );
        assert!(!prefers_wl_copy(
            Selection::Wayland,
            Some(OsStr::new("/mend-test-no-such-directory"))
        ));
        let _ = std::fs::remove_dir_all(directory);
    }
}
