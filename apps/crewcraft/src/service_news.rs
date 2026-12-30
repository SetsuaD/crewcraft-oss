//! What is new in all the rooms a service may read (task T551): `crewcraft service news`, for a program that answers
//! people, such as a bot. It prints each message that was posted, edited or deleted since the last time, as one JSON
//! object a line, and keeps where it is in each room in a file of its own.
//!
//! Owns: the places file, which rooms have something new, the order of printing and keeping (below), and going on after
//! a lost connection. Called by `main`. Calls `service_cli` (the store, the connection and its certificate),
//! `service_link` (the requests) and `service_read_json` (the lines).
//!
//! The server sends a service nothing it did not ask for. So this asks every `EVERY` for the service's rooms, which say
//! where the last change of each is, and reads only the rooms that moved: one small question while nothing happens.
//!
//! Order: a page is read, its lines are printed, and only then its place is kept. When the program stops in between, the
//! same lines are printed again the next time, and none is lost.
//!
//! The service's own messages are left out, so a bot does not answer itself.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crewcraft_proto::service_rooms::OwnRoom;
use serde_json::{Value, json};

use crate::connect::Transport;
use crate::service_cli::{self, Certificate, E_NO_SUCH_ROOM, E_NOT_ALLOWED, ServiceError};
use crate::service_link::{LinkError, ServiceLink};
use crate::service_read_json;
use crate::unsent_file;

/// How often the server is asked whether a room moved.
const EVERY: Duration = Duration::from_secs(2);
/// How long to wait before trying again after a lost connection: the first time, and at most.
const AGAIN: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));
/// How often the certificate's age is looked at on one connection.
const CERTIFICATE_EVERY: Duration = Duration::from_secs(60 * 60);
/// The longest places file read. A room's name and place take under 100 bytes.
const MAX_PLACES: u64 = 4 * 1024 * 1024;

/// How long to go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Until {
    /// Print what there is, also when it is nothing.
    Now,
    /// Wait until there is something, and print it.
    Something,
    /// Go on until the program is stopped.
    Stopped,
}

/// Why the news ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewsError {
    /// The service's store, connection or request.
    Service(ServiceError),
    /// The places file is there and could not be read, or is not one.
    Places(io::ErrorKind),
    /// The places file is another service's, or from another server.
    OtherPlaces,
    /// The place reached could not be kept. What was printed is printed again the next time.
    NotKept(io::ErrorKind),
    /// The lines could not be printed. They are printed again the next time.
    NotPrinted(io::ErrorKind),
}

impl fmt::Display for NewsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Service(error) => error.fmt(f),
            Self::Places(kind) => {
                write!(f, "the places file could not be read ({kind}); remove it to start again from everything the service may read")
            }
            Self::OtherPlaces => f.write_str("the places file belongs to another service or another server; name another file"),
            Self::NotKept(kind) => {
                write!(f, "the places file could not be written ({kind}); the last lines will be printed again the next time")
            }
            Self::NotPrinted(kind) => write!(f, "the lines could not be printed ({kind}); they will be printed again the next time"),
        }
    }
}

impl std::error::Error for NewsError {}

/// What is said beside the lines, for a log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// The connection was lost or not made. It is tried again.
    Lost(ServiceError),
    /// There is a connection again.
    Back,
    /// What became of the certificate.
    Certificate(Certificate),
}

/// Where the service is in each room: a file of its own, which nobody else needs to read.
struct Places {
    file: PathBuf,
    /// The service and its server, so that no other one's file is taken for this one's.
    service: String,
    server: String,
    rooms: BTreeMap<String, u64>,
}

impl Places {
    /// The places kept in `file`, or none yet when it is not there.
    fn open(file: &Path, service: String, server: String) -> Result<Self, NewsError> {
        let mut places = Self { file: file.to_owned(), service, server, rooms: BTreeMap::new() };
        let text = match std::fs::metadata(file).and_then(|found| if found.len() > MAX_PLACES { Err(not_places()) } else { std::fs::read(file) }) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(places),
            Err(error) => return Err(NewsError::Places(error.kind())),
        };
        let kept = serde_json::from_slice::<Value>(&text).map_err(|_| NewsError::Places(not_places().kind()))?;
        let is = |field: &str, mine: &str| kept.get(field).and_then(Value::as_str) == Some(mine);
        if !is("service", &places.service) || !is("server", &places.server) {
            return Err(NewsError::OtherPlaces);
        }
        let rooms = kept.get("rooms").and_then(Value::as_object);
        let rooms = rooms.and_then(|rooms| rooms.iter().map(|(room, place)| Some((room.clone(), place.as_u64()?))).collect());
        places.rooms = rooms.ok_or(NewsError::Places(not_places().kind()))?;
        Ok(places)
    }

    fn of(&self, room: &str) -> u64 {
        self.rooms.get(room).copied().unwrap_or(0)
    }

    fn keep(&mut self, room: &str, place: u64) -> Result<(), NewsError> {
        self.rooms.insert(room.to_owned(), place);
        let text = json!({ "service": self.service, "server": self.server, "rooms": self.rooms }).to_string();
        let name = self.file.file_name().and_then(|name| name.to_str()).ok_or(NewsError::NotKept(io::ErrorKind::InvalidFilename))?;
        let dir = self.file.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
        unsent_file::replace(dir, name, text.as_bytes()).map_err(|error| NewsError::NotKept(error.kind()))
    }
}

fn not_places() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

/// A connection, and when its certificate was last looked at.
struct Open {
    link: ServiceLink<Transport>,
    looked: Instant,
}

/// Print to `out` what is new, `until`, for the service whose record is in `store_dir`, going on from the places kept in
/// `places_file`. `timeout` bounds each answer of the server; `note` is told what a log should have.
///
/// A connection that is lost is made again, but for `Until::Now`, which says what happened. A server that no longer
/// admits the service looks like one that is away, so that is tried again too, and noted.
pub fn follow(
    store_dir: &Path,
    places_file: &Path,
    until: Until,
    timeout: Duration,
    out: &mut dyn Write,
    note: &mut dyn FnMut(Note),
) -> Result<(), NewsError> {
    let (service, server) = service_cli::who(store_dir).map_err(NewsError::Service)?;
    let mut places = Places::open(places_file, service, server)?;
    let (mut open, mut lost, mut pause): (Option<Open>, Option<ServiceError>, _) = (None, None, AGAIN.0);
    loop {
        match look(store_dir, &mut open, timeout, &mut places, out, note) {
            Ok(printed) => {
                if lost.take().is_some() {
                    note(Note::Back);
                }
                pause = AGAIN.0;
                if until == Until::Now || (until == Until::Something && printed) {
                    return Ok(());
                }
                thread::sleep(EVERY);
            }
            Err(NewsError::Service(error)) if until != Until::Now && passes(error) => {
                open = None;
                if lost.replace(error) != Some(error) {
                    note(Note::Lost(error));
                }
                thread::sleep(pause);
                pause = (pause * 2).min(AGAIN.1);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Whether trying again may help: the server is away, or drops the connection.
fn passes(error: ServiceError) -> bool {
    matches!(error, ServiceError::Connect(_) | ServiceError::Link(LinkError::Closed | LinkError::Io(_)))
}

/// Look once at every room, over the connection there is or a new one. Whether a line was printed.
fn look(
    store_dir: &Path,
    open: &mut Option<Open>,
    timeout: Duration,
    places: &mut Places,
    out: &mut dyn Write,
    note: &mut dyn FnMut(Note),
) -> Result<bool, NewsError> {
    let new = open.is_none();
    if new {
        *open = Some(Open { link: service_cli::open(store_dir, timeout).map_err(NewsError::Service)?, looked: Instant::now() });
    }
    let Some(Open { link, looked }) = open else { return Ok(false) };
    link.stream().sock.set_deadline(Instant::now() + timeout);
    let mut printed = false;
    for room in link.rooms().map_err(failed)? {
        printed |= read(link, timeout, &room, places, out)?;
    }
    if new || looked.elapsed() >= CERTIFICATE_EVERY {
        *looked = Instant::now();
        note(Note::Certificate(service_cli::keep_certificate(store_dir, link, service_cli::unix_now())));
    }
    Ok(printed)
}

/// Print what is new in `room`, and keep its place. Whether a line was printed.
fn read(link: &mut ServiceLink<Transport>, timeout: Duration, room: &OwnRoom, places: &mut Places, out: &mut dyn Write) -> Result<bool, NewsError> {
    let Some(head) = room.head else { return Ok(false) };
    let mut after = places.of(&room.room);
    if after == head {
        return Ok(false);
    }
    let mut text = String::new();
    // Not a place in this room: the server was restored from an older copy.
    if after > head {
        text.push_str(&service_read_json::again(&room.room));
        after = 0;
    }
    let mut printed = false;
    loop {
        link.stream().sock.set_deadline(Instant::now() + timeout);
        let (next, page) = match link.read(&room.room, after) {
            Ok(read) => read,
            // Taken out of the room, or its reading was ended, since the list was made.
            Err(LinkError::Refused(E_NO_SUCH_ROOM | E_NOT_ALLOWED)) => return Ok(printed),
            Err(error) => return Err(failed(error)),
        };
        if after != 0 && page.from > after {
            text.push_str(&service_read_json::missed(&room.room));
        }
        for row in page.rows.iter().filter(|row| row.author != places.service) {
            text.push_str(&service_read_json::news(&room.room, row));
        }
        if !text.is_empty() {
            out.write_all(text.as_bytes()).and_then(|()| out.flush()).map_err(|error| NewsError::NotPrinted(error.kind()))?;
            printed = true;
            text.clear();
        }
        places.keep(&room.room, next)?;
        after = next;
        if !page.more {
            return Ok(printed);
        }
    }
}

fn failed(error: LinkError) -> NewsError {
    NewsError::Service(ServiceError::Link(error))
}
