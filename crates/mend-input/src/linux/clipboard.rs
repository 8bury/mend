use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::Error;

pub(crate) const CAP: usize = 32 * 1024 * 1024;
const TEXT_CAP: usize = 1024 * 1024;
const READ_DEADLINE: Duration = Duration::from_secs(1);
const SNAPSHOT_DEADLINE: Duration = Duration::from_secs(3);
const SERVE_DEADLINE: Duration = Duration::from_secs(2);
const WATCH_POLL: Duration = Duration::from_millis(10);
const WATCH_REPLY: Duration = Duration::from_millis(1500);

const TEXT_TARGETS: [&str; 5] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "TEXT",
    "STRING",
];

type Result<T> = std::result::Result<T, Error>;
type Collected<T> = (Vec<(String, T)>, Vec<String>);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Snapshot {
    Empty,
    Wayland {
        formats: Vec<(String, Vec<u8>)>,
        skipped: Vec<String>,
    },
    X11 {
        formats: Vec<(String, X11Format)>,
        skipped: Vec<String>,
    },
}

const SNAPSHOT_UNKNOWN: u8 = 0;
const SNAPSHOT_OK: u8 = 1;
const SNAPSHOT_FAILED: u8 = 2;
const UNREADABLE: &str = "the clipboard could not be read, so Mend did not clear it";

static READY: Ready = Ready(AtomicU8::new(SNAPSHOT_UNKNOWN));

struct Ready(AtomicU8);

impl Ready {
    fn record(&self, snapshot: &Result<Snapshot>) {
        self.0.store(
            match snapshot {
                Ok(_) => SNAPSHOT_OK,
                Err(_) => SNAPSHOT_FAILED,
            },
            Ordering::SeqCst,
        );
    }

    fn reset(&self) {
        self.0.store(SNAPSHOT_UNKNOWN, Ordering::SeqCst);
    }

    fn settled(&self) -> bool {
        self.0.load(Ordering::SeqCst) != SNAPSHOT_UNKNOWN
    }

    fn check(&self) -> Result<()> {
        match self.0.load(Ordering::SeqCst) {
            SNAPSHOT_FAILED => Err(failed(UNREADABLE)),
            _ => Ok(()),
        }
    }
}

pub(crate) fn begin_capture() {
    READY.reset();
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct X11Format {
    target: u32,
    type_: u32,
    format: u8,
    data: Vec<u8>,
}

impl AsRef<[u8]> for X11Format {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Selection {
    Wayland,
    X11,
}

impl Selection {
    pub(crate) fn snapshot(self) -> Result<Snapshot> {
        let snapshot = match self {
            Self::Wayland => wayland::snapshot(),
            Self::X11 => x11::snapshot(),
        };
        READY.record(&snapshot);
        snapshot
    }

    pub(crate) fn text(self) -> Result<Option<String>> {
        match self {
            Self::Wayland => wayland::text(),
            Self::X11 => x11::text(),
        }
    }

    pub(crate) fn holds(self, mime: &str, bytes: &[u8]) -> Result<bool> {
        match self {
            Self::Wayland => wayland::holds(mime, bytes),
            Self::X11 => x11::holds("UTF8_STRING", bytes),
        }
    }

    pub(crate) fn restore(self, snapshot: Snapshot) -> Result<()> {
        match snapshot {
            Snapshot::Empty => self.clear(),
            Snapshot::Wayland { formats, skipped } => restore_formats(
                formats,
                skipped,
                !wayland::offers_data_control(),
                wayland::serve,
            ),
            Snapshot::X11 { formats, skipped } => {
                restore_formats(formats, skipped, false, |formats| {
                    x11::serve(formats.into_iter().map(|(_, format)| format).collect())
                })
            }
        }
    }

    fn clear(self) -> Result<()> {
        self.ensure_restorable()?;
        match self {
            Self::Wayland => wayland::serve(Vec::new()),
            Self::X11 => x11::serve(Vec::new()),
        }
    }

    pub(crate) fn ensure_restorable(self) -> Result<()> {
        if !READY.settled() {
            self.snapshot()?;
        }
        READY.check()
    }

    pub(crate) fn restorable(self) -> bool {
        self.ensure_restorable().is_ok()
    }

    pub(crate) fn keep_text(self, text: &str) -> Result<()> {
        match self {
            Self::Wayland => wayland::serve(vec![(
                crate::linux::paste::TEXT_MIME.to_owned(),
                text.as_bytes().to_vec(),
            )]),
            Self::X11 => x11::serve(vec![x11::text_format(text)?]),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Restore<T> {
    Whole(Vec<(String, T)>),
    Partial(Vec<(String, T)>, String),
}

fn restore_formats<T>(
    formats: Vec<(String, T)>,
    skipped: Vec<String>,
    one_format: bool,
    serve: impl FnOnce(Vec<(String, T)>) -> Result<()>,
) -> Result<()> {
    match restore_plan(formats, skipped, one_format) {
        Restore::Whole(formats) => serve(formats),
        Restore::Partial(formats, why) => {
            serve(formats)?;
            Err(failed(why))
        }
    }
}

fn restore_plan<T>(
    formats: Vec<(String, T)>,
    skipped: Vec<String>,
    one_format: bool,
) -> Restore<T> {
    if skipped.is_empty() {
        return Restore::Whole(formats);
    }
    let unread = names(&skipped);
    if !one_format {
        return Restore::Partial(
            formats,
            format!("the clipboard was only partly restored: {unread} could not be read"),
        );
    }
    let mut dropped = skipped;
    let mut text = Vec::new();
    let mut other = Vec::new();
    for (name, format) in formats {
        if is_text(&name) {
            text.push((name, format));
        } else {
            other.push((name, format));
        }
    }
    if text.is_empty() {
        return Restore::Partial(
            other,
            format!("the clipboard was only partly restored: {unread} could not be read"),
        );
    }
    dropped.extend(other.into_iter().map(|(name, _)| name));
    Restore::Partial(
        text,
        format!(
            "the clipboard was only partly restored: the text came back, {} did not",
            names(&dropped)
        ),
    )
}

fn is_text(name: &str) -> bool {
    name.starts_with("text/plain") || matches!(name, "UTF8_STRING" | "TEXT" | "STRING")
}

pub(crate) enum Watcher {
    Wayland(wayland::Watcher),
    X11(x11::Watcher),
}

impl Watcher {
    pub(crate) fn start(selection: Selection) -> Result<Self> {
        match selection {
            Selection::Wayland => wayland::watch().map(Self::Wayland),
            Selection::X11 => x11::watch().map(Self::X11),
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        match self {
            Self::Wayland(watcher) => watcher.generation(),
            Self::X11(watcher) => watcher.generation(),
        }
    }

    pub(crate) fn text(&self) -> Result<Option<String>> {
        match self {
            Self::Wayland(watcher) => watcher.text(),
            Self::X11(watcher) => watcher.text(),
        }
    }
}

pub(crate) fn wayland_without_data_control() -> bool {
    crate::linux::session::Session::detect().is_wayland() && !wayland::offers_data_control()
}

pub(crate) fn offers(interface: &str) -> bool {
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::{Connection, Dispatch, QueueHandle};

    struct Globals;

    impl Dispatch<WlRegistry, GlobalListContents> for Globals {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    let Ok(connection) = Connection::connect_to_env() else {
        return false;
    };
    let Ok((globals, _queue)) = registry_queue_init::<Globals>(&connection) else {
        return false;
    };
    globals
        .contents()
        .with_list(|list| list.iter().any(|global| global.interface == interface))
}

fn failed(why: impl Into<String>) -> Error {
    Error::Failed(why.into())
}

fn too_large(budget: usize) -> Error {
    let mib = budget / (1024 * 1024);
    let limit = if mib > 0 {
        format!("{mib} MiB")
    } else {
        format!("{} KiB", (budget / 1024).max(1))
    };
    failed(format!("the clipboard holds more than {limit}"))
}

fn preferred(mime: &str) -> Option<usize> {
    TEXT_TARGETS
        .iter()
        .position(|target| *target == mime)
        .or_else(|| (mime == "image/png").then_some(TEXT_TARGETS.len()))
}

fn names(skipped: &[String]) -> String {
    const SHOWN: usize = 8;
    let mut listed = skipped
        .iter()
        .take(SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if skipped.len() > SHOWN {
        listed.push_str(&format!(", +{} more", skipped.len() - SHOWN));
    }
    listed
}

fn collect_formats<K: Copy, T: AsRef<[u8]>>(
    formats: Vec<(K, String)>,
    cap: usize,
    overall: Instant,
    mut read: impl FnMut(K, &str, usize, Instant) -> Result<T>,
) -> Result<Collected<T>> {
    let offered = formats.len();
    let mut order: Vec<usize> = (0..offered).collect();
    order.sort_by_key(|index| preferred(&formats[*index].1).unwrap_or(usize::MAX));
    let mut read_formats: Vec<Option<(String, T)>> = (0..offered).map(|_| None).collect();
    let mut total = 0;
    let mut skipped: Vec<String> = Vec::new();
    for index in order {
        let (key, mime) = &formats[index];
        let deadline = (Instant::now() + READ_DEADLINE).min(overall);
        if Instant::now() >= deadline {
            skipped.push(mime.clone());
            continue;
        }
        let budget = cap.saturating_sub(total);
        match read(*key, mime, budget, deadline) {
            Ok(data) if data.as_ref().len() <= budget => {
                total += data.as_ref().len();
                read_formats[index] = Some((mime.clone(), data));
            }
            Ok(_) => skipped.push(mime.clone()),
            Err(_) => skipped.push(mime.clone()),
        }
    }
    let read_formats: Vec<(String, T)> = read_formats.into_iter().flatten().collect();
    if read_formats.is_empty() && offered > 0 {
        return Err(failed(format!(
            "none of the clipboard's {offered} formats could be read ({})",
            names(&skipped)
        )));
    }
    Ok((read_formats, skipped))
}

fn wl_paste(args: &[&str], budget: usize, deadline: Instant) -> Result<Option<Vec<u8>>> {
    let mut child = Command::new("wl-paste")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            failed(format!(
                "could not start wl-paste; install wl-clipboard: {error}"
            ))
        })?;
    let result = (|| {
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| failed("wl-paste has no output"))?;
        let data = read_bounded(OwnedFd::from(stdout), budget, deadline)?;
        let status = finish(&mut child, deadline, "wl-paste")?;
        if !status.success() {
            return Ok(None);
        }
        Ok(Some(data))
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn wl_paste_text() -> Result<Option<String>> {
    let deadline = Instant::now() + READ_DEADLINE;
    let data = wl_paste(&["--no-newline", "--type", "text"], TEXT_CAP, deadline)?;
    Ok(data.and_then(|data| String::from_utf8(data).ok()))
}

fn wl_copy(args: &[&str], data: &[u8], deadline: Instant) -> Result<()> {
    let mut child = Command::new("wl-copy")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            failed(format!(
                "could not start wl-copy; install wl-clipboard: {error}"
            ))
        })?;
    let result = (|| {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| failed("wl-copy has no input"))?;
        write_bounded(OwnedFd::from(stdin), data, deadline)?;
        let status = finish(&mut child, deadline, "wl-copy")?;
        if !status.success() {
            return Err(failed("wl-copy could not own the clipboard"));
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn finish(
    child: &mut std::process::Child,
    deadline: Instant,
    name: &str,
) -> Result<std::process::ExitStatus> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(failed(format!("{name} did not finish in time")));
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } < 0 {
        return Err(Error::Failed(std::io::Error::last_os_error().to_string()));
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn set_nonblocking(fd: &OwnedFd) -> Result<()> {
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        return Err(Error::Failed(std::io::Error::last_os_error().to_string()));
    }
    Ok(())
}

fn wait_for(fd: RawFd, events: libc::c_short, deadline: Instant) -> Result<()> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(failed("timed out"));
    }
    let mut poll = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    let result = unsafe { libc::poll(&mut poll, 1, remaining.as_millis().max(1) as libc::c_int) };
    if result < 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != ErrorKind::Interrupted {
            return Err(Error::Failed(error.to_string()));
        }
    }
    Ok(())
}

fn readable(fd: RawFd, timeout: Duration) -> bool {
    let mut poll = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let ready = unsafe { libc::poll(&mut poll, 1, timeout.as_millis().max(1) as libc::c_int) };
    ready > 0
}

fn read_bounded(fd: OwnedFd, budget: usize, deadline: Instant) -> Result<Vec<u8>> {
    set_nonblocking(&fd)?;
    let mut file = std::fs::File::from(fd);
    let mut data = Vec::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(data),
            Ok(read) => {
                if data.len() + read > budget {
                    return Err(too_large(budget));
                }
                data.extend_from_slice(&buffer[..read]);
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                wait_for(file.as_raw_fd(), libc::POLLIN, deadline)?;
            }
            Err(error) => return Err(Error::Failed(error.to_string())),
        }
    }
}

fn write_bounded(fd: OwnedFd, data: &[u8], deadline: Instant) -> Result<()> {
    set_nonblocking(&fd)?;
    let mut file = std::fs::File::from(fd);
    let mut remaining = data;
    while !remaining.is_empty() {
        match file.write(remaining) {
            Ok(0) => return Err(failed("the reader closed the clipboard pipe")),
            Ok(written) => remaining = &remaining[written..],
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                wait_for(file.as_raw_fd(), libc::POLLOUT, deadline)?;
            }
            Err(error) => return Err(Error::Failed(error.to_string())),
        }
    }
    Ok(())
}

macro_rules! data_control {
    ($name:literal) => {
        use std::collections::HashMap;
        use std::os::fd::AsFd;

        use wayland_client::backend::ObjectId;
        use wayland_client::globals::{GlobalListContents, registry_queue_init};
        use wayland_client::protocol::wl_registry::{self, WlRegistry};
        use wayland_client::protocol::wl_seat::{self, WlSeat};
        use wayland_client::{
            Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child,
        };

        #[derive(Default)]
        struct State {
            offers: HashMap<ObjectId, Vec<String>>,
            selection: Option<Option<Offer>>,
            served: Vec<(String, Vec<u8>)>,
            done: bool,
            counter: Option<Arc<AtomicU64>>,
        }

        struct Session {
            connection: Connection,
            queue: EventQueue<State>,
            state: State,
            manager: Manager,
            device: Device,
        }

        fn connect() -> Result<Session> {
            let connection = Connection::connect_to_env()
                .map_err(|error| failed(format!("could not connect to the compositor: {error}")))?;
            let (globals, mut queue) = registry_queue_init::<State>(&connection).map_err(|error| {
                failed(format!("could not read the compositor's globals: {error}"))
            })?;
            let handle = queue.handle();
            let manager: Manager = globals.bind(&handle, 1..=1, ()).map_err(|_| {
                failed(concat!(
                    "the compositor offers no ",
                    $name,
                    " clipboard access"
                ))
            })?;
            let seat: WlSeat = globals
                .bind(&handle, 1..=1, ())
                .map_err(|_| failed("the compositor offers no seat"))?;
            let device = manager.get_data_device(&seat, &handle, ());
            let mut state = State::default();
            for _ in 0..2 {
                if state.selection.is_some() {
                    break;
                }
                queue
                    .roundtrip(&mut state)
                    .map_err(|error| failed(format!("could not read the clipboard: {error}")))?;
            }
            Ok(Session {
                connection,
                queue,
                state,
                manager,
                device,
            })
        }

        pub(super) fn snapshot() -> Result<Snapshot> {
            let overall = Instant::now() + SNAPSHOT_DEADLINE;
            let mut session = connect()?;
            let Some(Some(offer)) = session.state.selection.clone() else {
                return Ok(Snapshot::Empty);
            };
            let offer_id = offer.id();
            let mimes: Vec<(usize, String)> = session
                .state
                .offers
                .get(&offer.id())
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .collect();
            let (formats, skipped) =
                collect_formats(mimes, CAP, overall, |_, mime, budget, deadline| {
                    let (read, write) = pipe()?;
                    offer.receive(mime.to_owned(), write.as_fd());
                    drop(write);
                    session.connection.flush().map_err(|error| {
                        failed(format!("could not read the clipboard: {error}"))
                    })?;
                    read_bounded(read, budget, deadline)
                        .map_err(|_| failed(format!("could not read the clipboard's {mime}")))
                })?;
            session.queue.roundtrip(&mut session.state).map_err(|error| {
                failed(format!("could not follow the clipboard's selection: {error}"))
            })?;
            if !matches!(&session.state.selection, Some(Some(current)) if current.id() == offer_id)
            {
                return Err(failed("the clipboard changed while it was being read"));
            }
            if formats.is_empty() {
                return Err(failed("the clipboard offers no format Mend can read"));
            }
            Ok(Snapshot::Wayland { formats, skipped })
        }

        pub(super) fn text() -> Result<Option<String>> {
            let mut session = connect()?;
            offer_text(&mut session)
        }

        pub(super) fn holds(mime: &str, bytes: &[u8]) -> Result<bool> {
            let mut session = connect()?;
            session.queue.roundtrip(&mut session.state).map_err(|error| {
                failed(format!("could not follow the clipboard's selection: {error}"))
            })?;
            let Some(Some(offer)) = session.state.selection.clone() else {
                return Ok(false);
            };
            let offered = session
                .state
                .offers
                .get(&offer.id())
                .cloned()
                .unwrap_or_default();
            if !offered.iter().any(|candidate| candidate == mime) {
                return Ok(false);
            }
            let (read, write) = pipe()?;
            offer.receive(mime.to_owned(), write.as_fd());
            drop(write);
            session.connection.flush().map_err(|error| {
                failed(format!("could not read the clipboard: {error}"))
            })?;
            let data = read_bounded(read, CAP, Instant::now() + READ_DEADLINE)
                .map_err(|_| failed(format!("could not read the clipboard's {mime}")))?;
            Ok(data == bytes)
        }

        pub(super) fn serve(formats: Vec<(String, Vec<u8>)>) -> Result<()> {
            let mut session = connect()?;
            if formats.is_empty() {
                let source = session
                    .manager
                    .create_data_source(&session.queue.handle(), ());
                session.device.set_selection(Some(&source));
                session
                    .queue
                    .roundtrip(&mut session.state)
                    .map_err(|error| failed(format!("could not clear the clipboard: {error}")))?;
                session.device.set_selection(None);
                session
                    .queue
                    .roundtrip(&mut session.state)
                    .map_err(|error| failed(format!("could not clear the clipboard: {error}")))?;
                source.destroy();
                session.device.destroy();
                return Ok(());
            }
            let source = session
                .manager
                .create_data_source(&session.queue.handle(), ());
            for (mime, _) in &formats {
                source.offer(mime.clone());
            }
            session.device.set_selection(Some(&source));
            session.state.served = formats;
            session
                .queue
                .roundtrip(&mut session.state)
                .map_err(|error| failed(format!("could not own the clipboard: {error}")))?;
            thread::Builder::new()
                .name("mend-clipboard-restore".into())
                .spawn(move || {
                    while !session.state.done {
                        if session.queue.blocking_dispatch(&mut session.state).is_err() {
                            break;
                        }
                    }
                    source.destroy();
                    session.device.destroy();
                    let _ = session.connection.flush();
                })
                .map_err(|error| failed(format!("could not serve the clipboard: {error}")))?;
            Ok(())
        }

        pub(crate) struct Watcher {
            counter: Arc<AtomicU64>,
            requests: mpsc::Sender<Request>,
            stopped: Arc<AtomicBool>,
            thread: Option<thread::JoinHandle<()>>,
        }

        enum Request {
            Text(mpsc::Sender<Result<Option<String>>>),
            Stop,
        }

        impl Watcher {
            pub(super) fn generation(&self) -> u64 {
                self.counter.load(Ordering::SeqCst)
            }

            pub(super) fn text(&self) -> Result<Option<String>> {
                let (reply, inbox) = mpsc::channel();
                self.requests
                    .send(Request::Text(reply))
                    .map_err(|_| failed("the clipboard watcher stopped"))?;
                inbox
                    .recv_timeout(WATCH_REPLY)
                    .map_err(|_| failed("the clipboard did not answer in time"))?
            }
        }

        impl Drop for Watcher {
            fn drop(&mut self) {
                self.stopped.store(true, Ordering::SeqCst);
                let _ = self.requests.send(Request::Stop);
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
            }
        }

        pub(super) fn watch() -> Result<Watcher> {
            let mut session = connect()?;
            let counter = Arc::new(AtomicU64::new(0));
            session.state.counter = Some(Arc::clone(&counter));
            session
                .queue
                .roundtrip(&mut session.state)
                .map_err(|error| failed(format!("could not watch the clipboard: {error}")))?;
            let (requests, inbox) = mpsc::channel();
            let stopped = Arc::new(AtomicBool::new(false));
            let stop_requested = Arc::clone(&stopped);
            let thread = thread::Builder::new()
                .name("mend-clipboard-watch".into())
                .spawn(move || {
                    let mut stop = false;
                    while !stop && !stop_requested.load(Ordering::SeqCst) {
                        while let Ok(request) = inbox.try_recv() {
                            match request {
                                Request::Text(reply) => {
                                    let _ = reply.send(offer_text(&mut session));
                                }
                                Request::Stop => stop = true,
                            }
                        }
                        if stop || pump(&mut session).is_err() || session.state.done {
                            break;
                        }
                    }
                    session.device.destroy();
                    let _ = session.connection.flush();
                })
                .map_err(|error| failed(format!("could not watch the clipboard: {error}")))?;
            Ok(Watcher {
                counter,
                requests,
                stopped,
                thread: Some(thread),
            })
        }

        fn pump(session: &mut Session) -> Result<()> {
            session
                .queue
                .dispatch_pending(&mut session.state)
                .map_err(|error| failed(format!("could not watch the clipboard: {error}")))?;
            session
                .connection
                .flush()
                .map_err(|error| failed(format!("could not watch the clipboard: {error}")))?;
            let Some(guard) = session.queue.prepare_read() else {
                thread::sleep(WATCH_POLL);
                return Ok(());
            };
            if readable(guard.connection_fd().as_raw_fd(), WATCH_POLL) {
                guard
                    .read()
                    .map_err(|error| failed(format!("could not watch the clipboard: {error}")))?;
            }
            Ok(())
        }

        fn offer_text(session: &mut Session) -> Result<Option<String>> {
            session
                .queue
                .roundtrip(&mut session.state)
                .map_err(|error| failed(format!("could not follow the clipboard: {error}")))?;
            let Some(Some(offer)) = session.state.selection.clone() else {
                return Ok(None);
            };
            let mimes = session
                .state
                .offers
                .get(&offer.id())
                .cloned()
                .unwrap_or_default();
            let Some(mime) = TEXT_TARGETS
                .iter()
                .find(|wanted| mimes.iter().any(|mime| mime == *wanted))
            else {
                return Ok(None);
            };
            let (read, write) = pipe()?;
            offer.receive((*mime).to_owned(), write.as_fd());
            drop(write);
            session
                .connection
                .flush()
                .map_err(|error| failed(format!("could not read the clipboard: {error}")))?;
            let data = read_bounded(read, TEXT_CAP, Instant::now() + READ_DEADLINE)
                .map_err(|_| failed("could not read the clipboard's text"))?;
            Ok(String::from_utf8(data).ok())
        }

        impl Dispatch<WlRegistry, GlobalListContents> for State {
            fn event(
                _: &mut Self,
                _: &WlRegistry,
                _: wl_registry::Event,
                _: &GlobalListContents,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }

        impl Dispatch<WlSeat, ()> for State {
            fn event(
                _: &mut Self,
                _: &WlSeat,
                _: wl_seat::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }

        impl Dispatch<Manager, ()> for State {
            fn event(
                _: &mut Self,
                _: &Manager,
                _: manager::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }

        impl Dispatch<Device, ()> for State {
            fn event(
                state: &mut Self,
                _: &Device,
                event: device::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    device::Event::DataOffer { id } => {
                        state.offers.insert(id.id(), Vec::new());
                    }
                    device::Event::Selection { id } => {
                        if let Some(Some(previous)) = state.selection.take()
                            && Some(&previous) != id.as_ref()
                        {
                            state.offers.remove(&previous.id());
                            previous.destroy();
                        }
                        state.selection = Some(id);
                        if let Some(counter) = &state.counter {
                            counter.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    device::Event::Finished => state.done = true,
                    _ => {}
                }
            }

            event_created_child!(State, Device, [
                device::EVT_DATA_OFFER_OPCODE => (Offer, ()),
            ]);
        }

        impl Dispatch<Offer, ()> for State {
            fn event(
                state: &mut Self,
                offer: &Offer,
                event: offer::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let offer::Event::Offer { mime_type } = event {
                    state.offers.entry(offer.id()).or_default().push(mime_type);
                }
            }
        }

        impl Dispatch<Source, ()> for State {
            fn event(
                state: &mut Self,
                _: &Source,
                event: source::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    source::Event::Send { mime_type, fd } => {
                        if let Some((_, data)) =
                            state.served.iter().find(|(mime, _)| *mime == mime_type)
                        {
                            let _ = write_bounded(fd, data, Instant::now() + SERVE_DEADLINE);
                        }
                    }
                    source::Event::Cancelled => state.done = true,
                    _ => {}
                }
            }
        }
    };
}

mod wayland {
    use super::*;

    pub(super) fn snapshot() -> Result<Snapshot> {
        if offers(ext::GLOBAL) {
            ext::snapshot()
        } else if offers(wlr::GLOBAL) {
            wlr::snapshot()
        } else {
            wl_clipboard::snapshot()
        }
    }

    pub(super) fn holds(mime: &str, bytes: &[u8]) -> Result<bool> {
        if offers(ext::GLOBAL) {
            ext::holds(mime, bytes)
        } else if offers(wlr::GLOBAL) {
            wlr::holds(mime, bytes)
        } else {
            wl_clipboard::holds(mime, bytes)
        }
    }

    pub(super) fn text() -> Result<Option<String>> {
        if offers(ext::GLOBAL) {
            ext::text()
        } else if offers(wlr::GLOBAL) {
            wlr::text()
        } else {
            super::wl_paste_text()
        }
    }

    pub(super) fn offers_data_control() -> bool {
        offers(ext::GLOBAL) || offers(wlr::GLOBAL)
    }

    pub(crate) enum Watcher {
        Ext(ext::Watcher),
        Wlr(wlr::Watcher),
    }

    impl Watcher {
        pub(super) fn generation(&self) -> u64 {
            match self {
                Self::Ext(watcher) => watcher.generation(),
                Self::Wlr(watcher) => watcher.generation(),
            }
        }

        pub(super) fn text(&self) -> Result<Option<String>> {
            match self {
                Self::Ext(watcher) => watcher.text(),
                Self::Wlr(watcher) => watcher.text(),
            }
        }
    }

    pub(super) fn watch() -> Result<Watcher> {
        if offers(ext::GLOBAL) {
            ext::watch().map(Watcher::Ext)
        } else if offers(wlr::GLOBAL) {
            wlr::watch().map(Watcher::Wlr)
        } else {
            Err(missing())
        }
    }

    pub(super) fn serve(formats: Vec<(String, Vec<u8>)>) -> Result<()> {
        if offers(ext::GLOBAL) {
            ext::serve(formats)
        } else if offers(wlr::GLOBAL) {
            wlr::serve(formats)
        } else {
            wl_clipboard::serve(formats)
        }
    }

    fn missing() -> Error {
        failed("the compositor offers no ext-data-control or wlr-data-control clipboard access")
    }

    mod wl_clipboard {
        use super::super::*;

        pub(super) fn snapshot() -> Result<Snapshot> {
            let overall = Instant::now() + SNAPSHOT_DEADLINE;
            let Some(listed) =
                wl_paste(&["--list-types"], TEXT_CAP, Instant::now() + READ_DEADLINE)?
            else {
                return Ok(Snapshot::Empty);
            };
            let listed = String::from_utf8_lossy(&listed);
            let offered: Vec<(usize, String)> = listed
                .lines()
                .map(str::trim)
                .filter(|mime| !mime.is_empty())
                .enumerate()
                .map(|(index, mime)| (index, mime.to_owned()))
                .collect();
            if offered.is_empty() {
                return Ok(Snapshot::Empty);
            }
            let (formats, skipped) =
                collect_formats(offered, CAP, overall, |_, mime, budget, deadline| {
                    wl_paste(&["--no-newline", "--type", mime], budget, deadline)?.ok_or_else(
                        || failed(format!("wl-paste could not read the clipboard's {mime}")),
                    )
                })?;
            Ok(Snapshot::Wayland { formats, skipped })
        }

        pub(super) fn holds(mime: &str, bytes: &[u8]) -> Result<bool> {
            let deadline = Instant::now() + READ_DEADLINE;
            let Some(listed) = wl_paste(&["--list-types"], TEXT_CAP, deadline)? else {
                return Ok(false);
            };
            let listed = String::from_utf8_lossy(&listed);
            if !listed.lines().map(str::trim).any(|offered| offered == mime) {
                return Ok(false);
            }
            let data = wl_paste(&["--no-newline", "--type", mime], CAP, deadline)?
                .ok_or_else(|| failed(format!("wl-paste could not read the clipboard's {mime}")))?;
            Ok(data == bytes)
        }

        pub(super) fn serve(formats: Vec<(String, Vec<u8>)>) -> Result<()> {
            if formats.is_empty() {
                return wl_copy(&["--clear"], &[], Instant::now() + READ_DEADLINE);
            }
            let best = formats
                .iter()
                .enumerate()
                .min_by_key(|(index, (mime, _))| (preferred(mime).unwrap_or(usize::MAX), *index))
                .map(|(index, _)| index)
                .unwrap_or(0);
            let (mime, data) = &formats[best];
            wl_copy(&["--type", mime], data, Instant::now() + SERVE_DEADLINE)?;
            if formats.len() > 1 {
                let mut lost: Vec<String> = formats
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != best)
                    .map(|(_, (mime, _))| mime.clone())
                    .collect();
                lost.sort();
                return Err(failed(format!(
                    "wl-copy can put back only one format, so {} did not return",
                    names(&lost)
                )));
            }
            Ok(())
        }
    }

    mod ext {
        pub(super) const GLOBAL: &str = "ext_data_control_manager_v1";

        use device::ExtDataControlDeviceV1 as Device;
        use manager::ExtDataControlManagerV1 as Manager;
        use offer::ExtDataControlOfferV1 as Offer;
        use source::ExtDataControlSourceV1 as Source;
        use wayland_protocols::ext::data_control::v1::client::{
            ext_data_control_device_v1 as device, ext_data_control_manager_v1 as manager,
            ext_data_control_offer_v1 as offer, ext_data_control_source_v1 as source,
        };

        use super::super::*;

        data_control!("ext-data-control");
    }

    mod wlr {
        pub(super) const GLOBAL: &str = "zwlr_data_control_manager_v1";

        use device::ZwlrDataControlDeviceV1 as Device;
        use manager::ZwlrDataControlManagerV1 as Manager;
        use offer::ZwlrDataControlOfferV1 as Offer;
        use source::ZwlrDataControlSourceV1 as Source;
        use wayland_protocols_wlr::data_control::v1::client::{
            zwlr_data_control_device_v1 as device, zwlr_data_control_manager_v1 as manager,
            zwlr_data_control_offer_v1 as offer, zwlr_data_control_source_v1 as source,
        };

        use super::super::*;

        data_control!("wlr-data-control");
    }
}

mod x11 {
    use std::collections::HashMap;

    use x11rb::connection::{Connection, RequestConnection};
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        AtomEnum, ChangeWindowAttributesAux, ConnectionExt, CreateWindowAux, EventMask, PropMode,
        Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, Window, WindowClass,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;
    use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME, NONE};

    use super::*;

    x11rb::atom_manager! {
        Atoms: AtomsCookie {
            CLIPBOARD,
            TARGETS,
            MULTIPLE,
            TIMESTAMP,
            SAVE_TARGETS,
            DELETE,
            INCR,
            MEND_CLIPBOARD,
            UTF8_STRING,
        }
    }

    fn connect() -> Result<(RustConnection, usize, Atoms)> {
        let (connection, screen) = x11rb::connect(None)
            .map_err(|error| failed(format!("could not connect to the X server: {error}")))?;
        let atoms = Atoms::new(&connection)
            .map_err(|error| failed(format!("could not read the X11 atoms: {error}")))?
            .reply()
            .map_err(|error| failed(format!("could not read the X11 atoms: {error}")))?;
        Ok((connection, screen, atoms))
    }

    fn window(connection: &RustConnection, screen: usize) -> Result<Window> {
        let root = connection.setup().roots[screen].root;
        let window = connection
            .generate_id()
            .map_err(|error| failed(format!("could not open an X11 window: {error}")))?;
        connection
            .create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                COPY_FROM_PARENT,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .map_err(|error| failed(format!("could not open an X11 window: {error}")))?
            .check()
            .map_err(|error| failed(format!("could not open an X11 window: {error}")))?;
        Ok(window)
    }

    pub(super) fn holds(target: &str, bytes: &[u8]) -> Result<bool> {
        let deadline = Instant::now() + READ_DEADLINE;
        let (connection, screen, atoms) = connect()?;
        let owner = connection
            .get_selection_owner(atoms.CLIPBOARD)?
            .reply()?
            .owner;
        if owner == NONE {
            return Ok(true);
        }
        let target = connection
            .intern_atom(false, target.as_bytes())?
            .reply()?
            .atom;
        let window = window(&connection, screen)?;
        let format = convert(&connection, &atoms, window, target, CAP, deadline);
        let _ = connection.destroy_window(window);
        let _ = connection.flush();
        Ok(format?.is_some_and(|format| format.data == bytes))
    }

    fn next_event(connection: &RustConnection, deadline: Instant) -> Result<Event> {
        loop {
            if let Some(event) = connection.poll_for_event()? {
                return Ok(event);
            }
            if Instant::now() >= deadline {
                return Err(failed("the clipboard owner did not answer in time"));
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    pub(super) fn snapshot() -> Result<Snapshot> {
        let overall = Instant::now() + SNAPSHOT_DEADLINE;
        let (connection, screen, atoms) = connect()?;
        let owner = connection
            .get_selection_owner(atoms.CLIPBOARD)?
            .reply()?
            .owner;
        if owner == NONE {
            return Ok(Snapshot::Empty);
        }
        let mut requestor = window(&connection, screen)?;
        let result = (|| {
            let targets = convert(
                &connection,
                &atoms,
                requestor,
                atoms.TARGETS,
                CAP,
                (Instant::now() + READ_DEADLINE).min(overall),
            )?
            .ok_or_else(|| failed("the clipboard owner offers no readable targets"))?;
            let skipped = [
                atoms.TARGETS,
                atoms.MULTIPLE,
                atoms.TIMESTAMP,
                atoms.SAVE_TARGETS,
                atoms.DELETE,
            ];
            let targets: Vec<u32> = targets
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| u32::from_ne_bytes(*bytes))
                .filter(|target| !skipped.contains(target))
                .collect();
            let cookies = targets
                .iter()
                .map(|target| connection.get_atom_name(*target))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let mut wanted = Vec::with_capacity(targets.len());
            for (target, cookie) in targets.iter().zip(cookies) {
                let name = cookie.reply()?.name;
                wanted.push((*target, String::from_utf8_lossy(&name).into_owned()));
            }
            let mut stale = false;
            let (formats, unread) =
                collect_formats(wanted, CAP, overall, |target, name, budget, deadline| {
                    if stale {
                        let _ = connection.destroy_window(requestor);
                        requestor = window(&connection, screen)?;
                        stale = false;
                    }
                    let read = convert(&connection, &atoms, requestor, target, budget, deadline)
                        .and_then(|format| {
                            format.ok_or_else(|| {
                                failed(format!("the clipboard owner does not offer {name}"))
                            })
                        });
                    stale = read.is_err();
                    read
                })?;
            if connection
                .get_selection_owner(atoms.CLIPBOARD)?
                .reply()?
                .owner
                != owner
            {
                return Err(failed("the clipboard changed while it was being read"));
            }
            if formats.is_empty() {
                return Err(failed("the clipboard owner offers no format Mend can read"));
            }
            Ok(Snapshot::X11 {
                formats,
                skipped: unread,
            })
        })();
        let _ = connection.destroy_window(requestor);
        let _ = connection.flush();
        result
    }

    pub(super) fn text() -> Result<Option<String>> {
        let overall = Instant::now() + READ_DEADLINE;
        let (connection, screen, atoms) = connect()?;
        if connection
            .get_selection_owner(atoms.CLIPBOARD)?
            .reply()?
            .owner
            == NONE
        {
            return Ok(None);
        }
        let window = window(&connection, screen)?;
        let result = (|| {
            for target in TEXT_TARGETS {
                let deadline = (Instant::now() + READ_DEADLINE).min(overall);
                if Instant::now() >= deadline {
                    return Ok(None);
                }
                let target = connection
                    .intern_atom(false, target.as_bytes())?
                    .reply()?
                    .atom;
                let Some(format) =
                    convert(&connection, &atoms, window, target, TEXT_CAP, deadline)?
                else {
                    continue;
                };
                let latin1 = target == connection.intern_atom(false, b"STRING")?.reply()?.atom;
                if let Some(text) = decode_text(format.data, latin1) {
                    return Ok(Some(text));
                }
            }
            Ok(None)
        })();
        let _ = connection.destroy_window(window);
        let _ = connection.flush();
        result
    }

    pub(crate) struct Watcher {
        counter: Arc<AtomicU64>,
        stopped: Arc<AtomicBool>,
        thread: Option<thread::JoinHandle<()>>,
    }

    impl Watcher {
        pub(super) fn generation(&self) -> u64 {
            self.counter.load(Ordering::SeqCst)
        }

        pub(super) fn text(&self) -> Result<Option<String>> {
            text()
        }
    }

    impl Drop for Watcher {
        fn drop(&mut self) {
            self.stopped.store(true, Ordering::SeqCst);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    pub(super) fn watch() -> Result<Watcher> {
        use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};

        let (connection, screen, atoms) = connect()?;
        connection.xfixes_query_version(5, 0)?.reply()?;
        let window = window(&connection, screen)?;
        connection
            .xfixes_select_selection_input(
                window,
                atoms.CLIPBOARD,
                SelectionEventMask::SET_SELECTION_OWNER,
            )?
            .check()?;
        connection.flush()?;
        let counter = Arc::new(AtomicU64::new(0));
        let stopped = Arc::new(AtomicBool::new(false));
        let stop_requested = Arc::clone(&stopped);
        let counted = Arc::clone(&counter);
        let thread = thread::Builder::new()
            .name("mend-clipboard-watch".into())
            .spawn(move || {
                while !stop_requested.load(Ordering::SeqCst) {
                    match connection.poll_for_event() {
                        Ok(Some(Event::XfixesSelectionNotify(event))) => {
                            if event.selection == atoms.CLIPBOARD {
                                counted.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => thread::sleep(WATCH_POLL),
                        Err(_) => break,
                    }
                    let _ = connection.flush();
                }
                let _ = connection.destroy_window(window);
                let _ = connection.flush();
            })
            .map_err(|error| failed(format!("could not watch the clipboard: {error}")))?;
        Ok(Watcher {
            counter,
            stopped,
            thread: Some(thread),
        })
    }

    fn decode_text(data: Vec<u8>, latin1: bool) -> Option<String> {
        match String::from_utf8(data) {
            Ok(text) => Some(text),
            Err(error) if latin1 => Some(error.into_bytes().into_iter().map(char::from).collect()),
            Err(_) => None,
        }
    }

    fn convert(
        connection: &RustConnection,
        atoms: &Atoms,
        requestor: Window,
        target: u32,
        budget: usize,
        deadline: Instant,
    ) -> Result<Option<X11Format>> {
        let property = atoms.MEND_CLIPBOARD;
        connection.delete_property(requestor, property)?;
        connection.convert_selection(requestor, atoms.CLIPBOARD, target, property, CURRENT_TIME)?;
        connection.flush()?;
        let notify = loop {
            if let Event::SelectionNotify(notify) = next_event(connection, deadline)?
                && notify.requestor == requestor
                && notify.target == target
                && (notify.property == property || notify.property == NONE)
            {
                break notify;
            }
        };
        if notify.property == NONE {
            return Ok(None);
        }
        let reply = connection
            .get_property(true, requestor, property, AtomEnum::ANY, 0, u32::MAX)?
            .reply()?;
        if reply.type_ != atoms.INCR {
            if reply.value.len() > budget {
                return Err(too_large(budget));
            }
            return Ok(Some(X11Format {
                target,
                type_: reply.type_,
                format: reply.format,
                data: reply.value,
            }));
        }
        connection.flush()?;
        let mut format = X11Format {
            target,
            type_: NONE,
            format: 8,
            data: Vec::new(),
        };
        loop {
            match next_event(connection, deadline)? {
                Event::PropertyNotify(event)
                    if event.window == requestor
                        && event.atom == property
                        && event.state == Property::NEW_VALUE =>
                {
                    let chunk = connection
                        .get_property(true, requestor, property, AtomEnum::ANY, 0, u32::MAX)?
                        .reply()?;
                    connection.flush()?;
                    if chunk.value.is_empty() {
                        return Ok(Some(format));
                    }
                    if format.data.len() + chunk.value.len() > budget {
                        return Err(too_large(budget));
                    }
                    format.type_ = chunk.type_;
                    format.format = chunk.format;
                    format.data.extend_from_slice(&chunk.value);
                }
                _ => {}
            }
        }
    }

    pub(super) fn text_format(text: &str) -> Result<X11Format> {
        let (_, _, atoms) = connect()?;
        Ok(X11Format {
            target: atoms.UTF8_STRING,
            type_: atoms.UTF8_STRING,
            format: 8,
            data: text.as_bytes().to_vec(),
        })
    }

    pub(super) fn serve(formats: Vec<X11Format>) -> Result<()> {
        let (connection, screen, atoms) = connect()?;
        if formats.is_empty() {
            connection
                .set_selection_owner(NONE, atoms.CLIPBOARD, CURRENT_TIME)?
                .check()?;
            return Ok(());
        }
        let window = window(&connection, screen)?;
        connection
            .set_selection_owner(window, atoms.CLIPBOARD, CURRENT_TIME)?
            .check()?;
        if connection
            .get_selection_owner(atoms.CLIPBOARD)?
            .reply()?
            .owner
            != window
        {
            return Err(failed("could not own the X11 clipboard"));
        }
        thread::Builder::new()
            .name("mend-clipboard-restore".into())
            .spawn(move || serve_until_cleared(&connection, &atoms, window, &formats))
            .map_err(|error| failed(format!("could not serve the clipboard: {error}")))?;
        Ok(())
    }

    fn serve_until_cleared(
        connection: &RustConnection,
        atoms: &Atoms,
        window: Window,
        formats: &[X11Format],
    ) {
        let chunk = (connection.maximum_request_bytes() / 2).min(256 * 1024) & !3;
        let mut transfers = HashMap::<(Window, u32), (usize, usize)>::new();
        while let Ok(event) = connection.wait_for_event() {
            match event {
                Event::SelectionRequest(request) => {
                    let property = if request.property == NONE {
                        request.target
                    } else {
                        request.property
                    };
                    let served = if request.target == atoms.TARGETS {
                        let targets: Vec<u32> = std::iter::once(atoms.TARGETS)
                            .chain(formats.iter().map(|format| format.target))
                            .collect();
                        connection
                            .change_property32(
                                PropMode::REPLACE,
                                request.requestor,
                                property,
                                AtomEnum::ATOM,
                                &targets,
                            )
                            .is_ok()
                    } else if let Some(index) = formats
                        .iter()
                        .position(|format| format.target == request.target)
                    {
                        let format = &formats[index];
                        if format.data.len() <= chunk {
                            put(
                                connection,
                                request.requestor,
                                property,
                                format,
                                &format.data,
                            )
                        } else {
                            let _ = connection.change_window_attributes(
                                request.requestor,
                                &ChangeWindowAttributesAux::new()
                                    .event_mask(EventMask::PROPERTY_CHANGE),
                            );
                            transfers.insert((request.requestor, property), (index, 0));
                            connection
                                .change_property32(
                                    PropMode::REPLACE,
                                    request.requestor,
                                    property,
                                    atoms.INCR,
                                    &[format.data.len() as u32],
                                )
                                .is_ok()
                        }
                    } else {
                        false
                    };
                    let _ = connection.send_event(
                        false,
                        request.requestor,
                        EventMask::default(),
                        SelectionNotifyEvent {
                            response_type: SELECTION_NOTIFY_EVENT,
                            sequence: 0,
                            time: request.time,
                            requestor: request.requestor,
                            selection: request.selection,
                            target: request.target,
                            property: if served { property } else { NONE },
                        },
                    );
                }
                Event::PropertyNotify(event) if event.state == Property::DELETE => {
                    let key = (event.window, event.atom);
                    if let Some((index, offset)) = transfers.get_mut(&key) {
                        let format = &formats[*index];
                        let end = (*offset + chunk).min(format.data.len());
                        put(
                            connection,
                            event.window,
                            event.atom,
                            format,
                            &format.data[*offset..end],
                        );
                        if *offset == end {
                            transfers.remove(&key);
                        } else {
                            *offset = end;
                        }
                    }
                }
                Event::SelectionClear(_) => break,
                _ => {}
            }
            let _ = connection.flush();
        }
        let _ = connection.destroy_window(window);
        let _ = connection.flush();
    }

    fn put(
        connection: &RustConnection,
        window: Window,
        property: u32,
        format: &X11Format,
        data: &[u8],
    ) -> bool {
        let unit = usize::from(format.format / 8).max(1);
        connection
            .change_property(
                PropMode::REPLACE,
                window,
                property,
                format.type_,
                format.format,
                (data.len() / unit) as u32,
                data,
            )
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(1)
    }

    fn offered(names: &[&str]) -> Vec<(usize, String)> {
        names
            .iter()
            .enumerate()
            .map(|(index, name)| (index, (*name).to_owned()))
            .collect()
    }

    fn names_of(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    fn kept(formats: Vec<(String, Vec<u8>)>) -> Vec<String> {
        formats.into_iter().map(|(mime, _)| mime).collect()
    }

    #[test]
    fn reading_stops_at_the_cap() {
        let (read, write) = pipe().unwrap();
        let writer = thread::spawn(move || {
            let mut file = std::fs::File::from(write);
            let _ = file.write_all(&[7; 4096]);
        });
        let result = read_bounded(read, 1024, Instant::now() + Duration::from_secs(2));
        writer.join().unwrap();
        assert!(result.is_err());
    }

    #[test]
    fn the_over_the_limit_message_names_the_limit_that_was_hit() {
        let clipboard = too_large(CAP).to_string();
        let text = too_large(TEXT_CAP).to_string();
        let small = too_large(2048).to_string();

        assert!(clipboard.contains("32 MiB"), "{clipboard}");
        assert!(text.contains("1 MiB"), "{text}");
        assert!(small.contains("2 KiB"), "{small}");
    }

    #[test]
    fn reading_returns_everything_within_the_cap() {
        let (read, write) = pipe().unwrap();
        let writer = thread::spawn(move || {
            std::fs::File::from(write).write_all(b"original").unwrap();
        });
        let data = read_bounded(read, 1024, Instant::now() + Duration::from_secs(2)).unwrap();
        writer.join().unwrap();
        assert_eq!(data, b"original");
    }

    #[test]
    fn a_silent_owner_times_out() {
        let (read, _write) = pipe().unwrap();
        let start = Instant::now();
        assert!(read_bounded(read, 1024, Instant::now() + Duration::from_millis(100)).is_err());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn an_unreadable_format_is_skipped_and_the_rest_keep_the_offer_order() {
        let (formats, skipped) = collect_formats(
            offered(&[
                "image/jxl",
                "text/plain;charset=utf-8",
                "image/heic",
                "image/png",
            ]),
            CAP,
            deadline(),
            |_, mime, _, _| match mime {
                "image/jxl" | "image/heic" => Err(failed("timed out")),
                _ => Ok(mime.as_bytes().to_vec()),
            },
        )
        .unwrap();
        assert_eq!(
            kept(formats),
            names_of(&["text/plain;charset=utf-8", "image/png"])
        );
        assert_eq!(skipped, names_of(&["image/jxl", "image/heic"]));
    }

    #[test]
    fn a_clipboard_with_no_readable_format_is_an_error() {
        let error = collect_formats(
            offered(&["image/jxl", "image/heic"]),
            CAP,
            deadline(),
            |_, _, _, _| Err::<Vec<u8>, _>(failed("timed out")),
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(message.contains("could be read"), "{message}");
        assert!(message.contains("image/jxl"), "{message}");
        assert!(message.contains("image/heic"), "{message}");
    }

    #[test]
    fn an_offer_with_no_formats_is_empty() {
        let (formats, skipped) = collect_formats(
            Vec::new(),
            CAP,
            deadline(),
            |_: usize, _, _, _| -> Result<Vec<u8>> { panic!("an empty offer reads nothing") },
        )
        .unwrap();
        assert!(formats.is_empty());
        assert!(skipped.is_empty());
    }

    #[test]
    fn formats_after_the_deadline_are_skipped_without_a_read() {
        let mut read = Vec::new();
        let error = collect_formats(
            offered(&["text/plain", "image/png"]),
            CAP,
            Instant::now(),
            |_, mime, _, _| {
                read.push(mime.to_owned());
                Ok(Vec::new())
            },
        )
        .unwrap_err();
        assert!(read.is_empty(), "read after the deadline: {read:?}");
        assert!(error.to_string().contains("could be read"), "{error}");
    }

    #[test]
    fn text_and_png_are_read_first_and_offered_back_in_offer_order() {
        let mut read = Vec::new();
        let (formats, skipped) = collect_formats(
            offered(&[
                "image/jxl",
                "text/html",
                "image/heic",
                "image/png",
                "text/plain",
                "UTF8_STRING",
            ]),
            CAP,
            deadline(),
            |_, mime, _, _| {
                read.push(mime.to_owned());
                Ok(Vec::new())
            },
        )
        .unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(
            read,
            names_of(&[
                "text/plain",
                "UTF8_STRING",
                "image/png",
                "image/jxl",
                "text/html",
                "image/heic",
            ])
        );
        assert_eq!(
            kept(formats),
            names_of(&[
                "image/jxl",
                "text/html",
                "image/heic",
                "image/png",
                "text/plain",
                "UTF8_STRING",
            ])
        );
    }

    #[test]
    fn a_format_over_the_remaining_cap_is_skipped_and_an_empty_one_is_kept() {
        let (formats, skipped) = collect_formats(
            offered(&["text/plain", "image/png", "image/heic"]),
            8,
            deadline(),
            |_, mime, budget, _| {
                Ok::<_, Error>(match mime {
                    "text/plain" => b"1234".to_vec(),
                    "image/png" => vec![0; budget + 1],
                    _ => Vec::new(),
                })
            },
        )
        .unwrap();
        assert_eq!(kept(formats), names_of(&["text/plain", "image/heic"]));
        assert_eq!(skipped, names_of(&["image/png"]));
    }

    #[test]
    fn each_format_gets_a_fresh_read_deadline() {
        let overall = Instant::now() + SNAPSHOT_DEADLINE;
        let mut deadlines = Vec::new();
        let (formats, skipped) = collect_formats(
            offered(&["a", "b", "c", "d"]),
            CAP,
            overall,
            |_, _, _, deadline| {
                deadlines.push(deadline);
                thread::sleep(Duration::from_millis(2));
                Ok(Vec::new())
            },
        )
        .unwrap();
        assert_eq!(formats.len(), 4);
        assert!(skipped.is_empty(), "{skipped:?}");
        assert!(
            deadlines.windows(2).all(|pair| pair[0] < pair[1]),
            "every read shares one deadline: {deadlines:?}"
        );
        assert!(deadlines.iter().all(|deadline| *deadline <= overall));
    }

    #[test]
    fn the_snapshot_stops_at_the_overall_cap() {
        let overall = Instant::now() + Duration::from_millis(40);
        let mut reads = 0;
        let (formats, unread) =
            collect_formats(offered(&["a", "b", "c"]), CAP, overall, |_, _, _, _| {
                reads += 1;
                thread::sleep(Duration::from_millis(25));
                Ok(Vec::<u8>::new())
            })
            .unwrap();
        assert_eq!(formats.len() + unread.len(), 3);
        assert_eq!(reads, formats.len());
        assert!(formats.len() <= 2, "{formats:?}");
        assert!(!unread.is_empty(), "the overall cap did not stop the reads");
    }

    #[test]
    fn a_complete_snapshot_is_restored_whole() {
        assert_eq!(
            restore_plan(
                vec![("text/plain".to_owned(), 1), ("image/png".to_owned(), 2)],
                Vec::new(),
                true
            ),
            Restore::Whole(vec![
                ("text/plain".to_owned(), 1),
                ("image/png".to_owned(), 2)
            ])
        );
        assert_eq!(
            restore_plan::<u8>(Vec::new(), Vec::new(), true),
            Restore::Whole(Vec::new())
        );
    }

    #[test]
    fn a_partial_snapshot_on_a_single_format_backend_puts_the_text_back() {
        let plan = restore_plan(
            vec![("text/plain".to_owned(), 1u8), ("image/png".to_owned(), 2)],
            vec!["image/heic".to_owned()],
            true,
        );
        match plan {
            Restore::Partial(formats, why) => {
                assert_eq!(formats, vec![("text/plain".to_owned(), 1)]);
                assert!(why.contains("image/heic"), "{why}");
                assert!(why.contains("image/png"), "{why}");
            }
            other => panic!("a partial snapshot with text must keep the text: {other:?}"),
        }
    }

    #[test]
    fn a_partial_snapshot_keeps_every_format_that_could_be_read() {
        let plan = restore_plan(
            vec![("text/plain".to_owned(), 1u8), ("image/png".to_owned(), 2)],
            vec!["image/heic".to_owned()],
            false,
        );
        match plan {
            Restore::Partial(formats, why) => {
                assert_eq!(
                    formats,
                    vec![("text/plain".to_owned(), 1), ("image/png".to_owned(), 2)],
                    "the image that was read must go back with the text"
                );
                assert!(why.contains("image/heic"), "{why}");
                assert!(!why.contains("image/png"), "{why}");
            }
            other => panic!("a readable image must still go back: {other:?}"),
        }
    }

    #[test]
    fn a_partial_snapshot_with_no_text_puts_the_readable_formats_back() {
        let plan = restore_plan(
            vec![("image/png".to_owned(), 1u8), ("image/bmp".to_owned(), 2)],
            vec!["image/heic".to_owned()],
            true,
        );
        match plan {
            Restore::Partial(formats, why) => {
                assert_eq!(
                    formats,
                    vec![("image/png".to_owned(), 1), ("image/bmp".to_owned(), 2)],
                    "the formats that were read must not be thrown away"
                );
                assert!(why.contains("image/heic"), "{why}");
            }
            other => panic!("a readable image must still go back: {other:?}"),
        }
    }

    #[test]
    fn a_partial_restore_on_a_single_format_backend_serves_the_text() {
        let mut served = Vec::new();
        let result = restore_formats(
            vec![("text/plain".to_owned(), 1u8), ("image/png".to_owned(), 2)],
            vec!["image/heic".to_owned()],
            true,
            |formats| {
                served = formats;
                Ok(())
            },
        );
        assert_eq!(served, vec![("text/plain".to_owned(), 1)]);
        let error = result.unwrap_err();
        assert!(error.to_string().contains("partly restored"), "{error}");
    }

    #[test]
    fn a_partial_restore_serves_every_format_it_could_read() {
        let mut served = Vec::new();
        let result = restore_formats(
            vec![("text/plain".to_owned(), 1u8), ("image/png".to_owned(), 2)],
            vec!["image/heic".to_owned()],
            false,
            |formats| {
                served = formats;
                Ok(())
            },
        );
        assert_eq!(
            served,
            vec![("text/plain".to_owned(), 1), ("image/png".to_owned(), 2)]
        );
        let error = result.unwrap_err();
        let message = error.to_string();
        assert!(message.contains("partly restored"), "{message}");
        assert!(message.contains("image/heic"), "{message}");
    }

    #[test]
    fn a_partial_restore_with_no_text_still_takes_the_clipboard_back() {
        let mut served = Vec::new();
        let result = restore_formats(
            vec![("image/png".to_owned(), 1u8)],
            vec!["image/heic".to_owned()],
            false,
            |formats| {
                served = formats;
                Ok(())
            },
        );
        assert_eq!(
            served,
            vec![("image/png".to_owned(), 1)],
            "Mend's own text must not be left on the clipboard"
        );
        let error = result.unwrap_err();
        assert!(error.to_string().contains("partly restored"), "{error}");
    }

    fn ready_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn a_failed_snapshot_keeps_the_clipboard() {
        let _guard = ready_lock();
        READY.record(&Err::<Snapshot, Error>(failed("timed out")));
        let cleared = Selection::X11.clear().unwrap_err();
        let emptied = Selection::Wayland.ensure_restorable().unwrap_err();
        assert!(!Selection::X11.restorable());
        READY.reset();
        for error in [cleared, emptied] {
            let message = error.to_string();
            assert!(message.contains("did not clear"), "{message}");
            assert!(
                matches!(error, Error::Failed(_)),
                "a clipboard that could not be read is not an unsupported desktop"
            );
        }
    }

    #[test]
    fn a_failed_snapshot_is_forgotten_at_the_next_capture() {
        let _guard = ready_lock();
        READY.record(&Err::<Snapshot, Error>(failed(
            "the clipboard changed while it was being read",
        )));
        assert!(
            Selection::Wayland.ensure_restorable().is_err(),
            "the failure blocks the clear in this capture"
        );

        begin_capture();

        assert!(!READY.settled(), "a new capture starts from a clean slate");
        READY.record(&Ok::<Snapshot, Error>(Snapshot::Empty));
        assert!(
            Selection::Wayland.ensure_restorable().is_ok(),
            "the next capture may clear the clipboard again"
        );
        READY.reset();
    }
}
