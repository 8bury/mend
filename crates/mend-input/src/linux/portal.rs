use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message;
use zbus::zvariant::OwnedObjectPath;
use zbus::zvariant::{OwnedValue, Type};

use crate::Error;

const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const DESKTOP_PATH: &str = "/org/freedesktop/portal/desktop";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";

const CALL_TIMEOUT: Duration = Duration::from_secs(5);
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
const KEYBOARD: u32 = 1;
const PERSIST_UNTIL_REVOKED: u32 = 2;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);
const WAIT_POLL: Duration = Duration::from_millis(50);

pub(crate) type Results = HashMap<String, OwnedValue>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Event {
    Closed,
}

#[derive(Debug)]
pub(crate) struct Refused {
    message: String,
    dismissed: bool,
}

impl Refused {
    pub(crate) fn failed(message: String) -> Self {
        Self {
            message,
            dismissed: false,
        }
    }

    pub(crate) fn dismissed(message: String) -> Self {
        Self {
            message,
            dismissed: true,
        }
    }

    pub(crate) fn is_dismissed(&self) -> bool {
        self.dismissed
    }
}

impl From<Refused> for Error {
    fn from(refused: Refused) -> Self {
        Error::Failed(refused.message)
    }
}

#[derive(Clone)]
pub(crate) struct SessionCloser {
    connection: Connection,
}

impl SessionCloser {
    pub(crate) fn close(&self, session: &str) {
        close_session(&self.connection, session);
    }
}

enum Signal {
    Session(String, Event),
    Response(String, u32, Results),
}

fn parse(message: &zbus::Message) -> Option<Signal> {
    let header = message.header();
    let path = header.path()?.to_string();
    let body = message.body();
    match (header.interface()?.as_str(), header.member()?.as_str()) {
        (SESSION, "Closed") => Some(Signal::Session(path, Event::Closed)),
        (REQUEST, "Response") => {
            let (code, results): (u32, Results) = body.deserialize().ok()?;
            Some(Signal::Response(path, code, results))
        }
        _ => None,
    }
}

fn unknown(error: &zbus::Error) -> bool {
    match error {
        zbus::Error::MethodError(name, _, _) => name
            .as_str()
            .starts_with("org.freedesktop.DBus.Error.Unknown"),
        _ => false,
    }
}

fn connect() -> zbus::Result<Connection> {
    zbus::blocking::connection::Builder::session()?
        .method_timeout(CALL_TIMEOUT)
        .build()
}

pub(crate) fn offers(interface: &str) -> bool {
    let Ok(connection) = connect() else {
        return false;
    };
    let property = (interface, "version");
    connection
        .call_method(
            Some(DESKTOP),
            DESKTOP_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &property,
        )
        .is_ok()
}

pub(crate) struct PortalBus {
    connection: Connection,
    signals: Receiver<Signal>,
    pending: VecDeque<(String, Event)>,
    sender: String,
    next_token: u32,
    interface: &'static str,
    pub(crate) version: u32,
}

impl PortalBus {
    pub(crate) fn open(interface: &'static str) -> Result<Option<Self>, Error> {
        let Ok(connection) = connect() else {
            return Ok(None);
        };
        let Some(sender) = connection
            .unique_name()
            .map(|name| name.trim_start_matches(':').replace('.', "_"))
        else {
            return Ok(None);
        };
        let (signals, received) = channel();
        let (ready, opened) = channel();
        let pumping = connection.clone();
        let spawned = thread::Builder::new()
            .name("mend-portal-signals".into())
            .spawn(move || {
                let Ok(builder) = MatchRule::builder()
                    .msg_type(message::Type::Signal)
                    .path_namespace(DESKTOP_PATH)
                else {
                    let _ = ready.send(false);
                    return;
                };
                let Ok(mut messages) =
                    MessageIterator::for_match_rule(builder.build(), &pumping, None)
                else {
                    let _ = ready.send(false);
                    return;
                };
                if ready.send(true).is_err() {
                    return;
                }
                for message in &mut messages {
                    let Ok(message) = message else { break };
                    if let Some(signal) = parse(&message)
                        && signals.send(signal).is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|error| Error::Failed(format!("could not watch the portal: {error}")))?;
        if opened.recv_timeout(OPEN_TIMEOUT) != Ok(true) {
            drop(spawned);
            return Ok(None);
        }
        let mut bus = Self {
            connection,
            signals: received,
            pending: VecDeque::new(),
            sender,
            next_token: 0,
            interface,
            version: 0,
        };
        match bus.call::<_, OwnedValue>(
            DESKTOP_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            &(interface, "version"),
        ) {
            Ok(version) => bus.version = u32::try_from(&version).unwrap_or(1),
            Err(_) => return Ok(None),
        }
        Ok(Some(bus))
    }

    pub(crate) fn call<B, R>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> zbus::Result<R>
    where
        B: serde::Serialize + Type,
        R: for<'d> serde::Deserialize<'d> + Type,
    {
        let reply =
            self.connection
                .call_method(Some(DESKTOP), path, Some(interface), method, body)?;
        reply.body().deserialize()
    }

    pub(crate) fn call_portal<B>(&self, method: &str, body: &B) -> Result<(), Error>
    where
        B: serde::Serialize + Type,
    {
        self.call::<_, ()>(DESKTOP_PATH, self.interface, method, body)
            .map_err(|error| {
                Error::Failed(format!(
                    "the {} portal refused {method}: {error}",
                    self.interface
                ))
            })
    }

    fn token(&mut self) -> String {
        self.next_token += 1;
        format!("mend{}_{}", std::process::id(), self.next_token)
    }

    fn request<B>(
        &mut self,
        method: &str,
        body: impl FnOnce(&str) -> B,
        timeout: Duration,
    ) -> Result<Results, Refused>
    where
        B: serde::Serialize + Type,
    {
        let token = self.token();
        let guessed = format!("{DESKTOP_PATH}/request/{}/{token}", self.sender);
        let interface = self.interface;
        let handle = match self.connection.call_method(
            Some(DESKTOP),
            DESKTOP_PATH,
            Some(interface),
            method,
            &body(&token),
        ) {
            Ok(reply) => reply.body().deserialize::<OwnedObjectPath>().ok(),
            Err(error) => {
                return Err(Refused::failed(format!(
                    "the {interface} portal refused {method}: {error}"
                )));
            }
        };
        let path = answered_path(handle, guessed);
        let deadline = Instant::now() + timeout;
        loop {
            match self.signals.recv_timeout(WAIT_POLL) {
                Ok(Signal::Response(answered, code, results)) if answered == path => {
                    return match code {
                        0 => Ok(results),
                        1 => Err(Refused::dismissed(format!(
                            "the {interface} request {method} was dismissed"
                        ))),
                        _ => Err(Refused::failed(format!(
                            "the {interface} portal could not complete {method}"
                        ))),
                    };
                }
                Ok(Signal::Session(session, event)) => self.pending.push_back((session, event)),
                Ok(Signal::Response(..)) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Refused::failed("the portal connection closed".into()));
                }
            }
            if Instant::now() >= deadline {
                return Err(Refused::failed(format!(
                    "the {interface} portal did not answer {method}"
                )));
            }
        }
    }

    pub(crate) fn create_session(&mut self) -> Result<OwnedObjectPath, Error> {
        let session_token = self.token();
        let results = self.request(
            "CreateSession",
            |token| {
                HashMap::from([
                    ("handle_token", token.to_owned()),
                    ("session_handle_token", session_token.clone()),
                ])
            },
            RESPONSE_TIMEOUT,
        )?;
        session_handle(&results).ok_or_else(|| {
            Error::Failed(format!("the {} portal returned no session", self.interface))
        })
    }

    pub(crate) fn select_devices(
        &mut self,
        session: &OwnedObjectPath,
        restore: Option<&str>,
    ) -> Result<(), Refused> {
        let persists = self.version >= 2;
        self.request(
            "SelectDevices",
            |token| {
                let mut options: HashMap<&str, zbus::zvariant::Value<'_>> =
                    HashMap::from([("handle_token", token.to_owned().into())]);
                options.insert("types", KEYBOARD.into());
                if persists {
                    options.insert("persist_mode", PERSIST_UNTIL_REVOKED.into());
                }
                if let Some(restore) = restore {
                    options.insert("restore_token", restore.into());
                }
                (session.clone(), options)
            },
            RESPONSE_TIMEOUT,
        )?;
        Ok(())
    }

    pub(crate) fn start(&mut self, session: &OwnedObjectPath) -> Result<Results, Refused> {
        self.request(
            "Start",
            |token| {
                (
                    session.clone(),
                    String::new(),
                    HashMap::from([("handle_token", token.to_owned())]),
                )
            },
            RESPONSE_TIMEOUT,
        )
    }

    pub(crate) fn close_session(&self, session: &str) {
        close_session(&self.connection, session);
    }

    pub(crate) fn closer(&self) -> SessionCloser {
        SessionCloser {
            connection: self.connection.clone(),
        }
    }

    pub(crate) fn events(&mut self) -> Vec<(String, Event)> {
        let mut queued = std::mem::take(&mut self.pending);
        queued.extend(self.signals.try_iter().filter_map(session_event));
        queued.into()
    }
}

impl Drop for PortalBus {
    fn drop(&mut self) {
        let _ = self.connection.clone().close();
    }
}

fn session_handle(results: &Results) -> Option<OwnedObjectPath> {
    let handle = results.get("session_handle")?;
    match <&str>::try_from(handle) {
        Ok(handle) => OwnedObjectPath::try_from(handle.to_owned()).ok(),
        Err(_) => OwnedObjectPath::try_from(handle.try_clone().ok()?).ok(),
    }
}

fn answered_path(handle: Option<OwnedObjectPath>, guessed: String) -> String {
    match handle {
        Some(handle) => handle.as_str().to_owned(),
        None => guessed,
    }
}

fn close_session(connection: &Connection, session: &str) {
    match connection.call_method(Some(DESKTOP), session, Some(SESSION), "Close", &()) {
        Ok(_) => {}
        Err(error) if unknown(&error) => {}
        Err(_) => {}
    }
}

fn session_event(signal: Signal) -> Option<(String, Event)> {
    match signal {
        Signal::Session(session, event) => Some((session, event)),
        Signal::Response(..) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_path_is_the_handle_the_portal_returned() {
        let handle = OwnedObjectPath::try_from(
            "/org/freedesktop/portal/desktop/request/1_42/portal_chose_this".to_owned(),
        )
        .unwrap();
        let guessed = "/org/freedesktop/portal/desktop/request/1_42/mend123_1".to_owned();
        assert_eq!(
            answered_path(Some(handle), guessed.clone()),
            "/org/freedesktop/portal/desktop/request/1_42/portal_chose_this"
        );
        assert_eq!(answered_path(None, guessed.clone()), guessed);
    }

    #[test]
    fn a_session_handle_is_read_whether_it_is_a_string_or_a_path() {
        use zbus::zvariant::{ObjectPath, Str};

        let path = "/org/freedesktop/portal/desktop/session/1_42/mend1_1";
        let as_string = HashMap::from([(
            "session_handle".to_owned(),
            OwnedValue::from(Str::from(path)),
        )]);
        assert_eq!(
            session_handle(&as_string).map(|handle| handle.as_str().to_owned()),
            Some(path.to_owned())
        );

        let as_path = HashMap::from([(
            "session_handle".to_owned(),
            OwnedValue::from(ObjectPath::try_from(path).unwrap()),
        )]);
        assert_eq!(
            session_handle(&as_path).map(|handle| handle.as_str().to_owned()),
            Some(path.to_owned())
        );

        assert_eq!(session_handle(&HashMap::new()), None);
        let nonsense = HashMap::from([("session_handle".to_owned(), OwnedValue::from(7_u32))]);
        assert_eq!(session_handle(&nonsense), None);
    }

    #[test]
    fn a_dismissed_request_is_told_apart_from_a_failed_one() {
        assert!(!Refused::failed("could not complete".into()).is_dismissed());
        assert!(Refused::dismissed("was dismissed".into()).is_dismissed());
        assert_eq!(
            Error::from(Refused::dismissed("was dismissed".into())).to_string(),
            "was dismissed"
        );
    }
}
