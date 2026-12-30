//! Incoming webhooks (task T564): `crewcraft service webhook`. A program that can only send an HTTP request to an address,
//! such as a monitor or a form, posts into a room of a service with it.
//!
//! Owns: the webhooks a service has (`webhooks.json` in its store folder), listening for the requests, and what is
//! answered. Called by `main`. Calls `service_cli` (posting over the service's own connection) and `crewcraft_dav::http`
//! (reading a request).
//!
//! The chat server has no part in it: it goes on answering only devices it enrolled. This runs where the service is
//! enrolled, listens on that computer alone unless it is told otherwise, and can do only what the service can: post in the
//! rooms it is in.
//!
//! An address ends in 128 random bits. The file holds only their hash, so whoever reads it cannot post. A request without
//! the right ones gets no answer at all: the connection closes, whatever was asked. So does one that a browser sends for a
//! page.
//!
//! One request is one message. A sender that gives an `Idempotency-Key` can send again after an answer that was lost,
//! and the message is there once. Nothing is kept here for later: a sender that gets 503 sends again.

use std::fmt;
use std::io::{self, BufReader, BufWriter, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crewcraft_dav::http::{Answer, Body, read_head};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::service_cli::{self, Certificate, E_BAD_TEXT, E_CONFLICT, E_RATE_LIMITED, Posted, ServiceError};
use crate::service_link::LinkError;
use crate::unsent_file;

/// The file in the store folder.
const FILE: &str = "webhooks.json";
const MAX_FILE: u64 = 1024 * 1024;
/// The most webhooks of one service.
pub const MAX_WEBHOOKS: usize = 200;
/// The longest name of one, and the longest place of a text in what is sent.
const MAX_NAME: usize = 64;
/// The most places a text is put together from.
const MAX_PLACES: usize = 8;
/// The most bytes a request sends. A message is much shorter, but it may be one field of many.
const MAX_BODY: u64 = 256 * 1024;
/// How long one request may take to arrive.
const ARRIVES: Duration = Duration::from_secs(10);
/// How often the service shows itself to the chat server, so that its certificate is renewed also when nothing is sent;
/// and how soon again after that failed.
const SHOWS: (Duration, Duration) = (Duration::from_secs(24 * 60 * 60), Duration::from_secs(60 * 60));
/// The most requests at one time. Others are closed at once.
const MAX_AT_ONCE: usize = 16;

/// One address that posts into one room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Webhook {
    pub name: String,
    pub room: String,
    /// Where the text is in the JSON that is sent, as JSON pointers (RFC 6901), one line each. None: it is `text`.
    pub places: Vec<String>,
    /// The SHA-256 of the address's secret end, in hex.
    hash: String,
}

/// Why nothing was done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookError {
    Service(ServiceError),
    /// The file is there and could not be read, or is not one.
    File(io::ErrorKind),
    NotKept(io::ErrorKind),
    NoRandom,
    BadName,
    BadRoom,
    BadPlace,
    Taken,
    TooMany,
    NoneOfThatName,
    /// The address is not this computer's alone, and that was not asked for.
    NotLocal,
    Listen(io::ErrorKind),
}

impl fmt::Display for WebhookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Service(error) => error.fmt(f),
            Self::File(kind) => write!(f, "{FILE} in the store folder could not be read ({kind})"),
            Self::NotKept(kind) => write!(f, "{FILE} in the store folder could not be written ({kind}); nothing changed"),
            Self::NoRandom => f.write_str("this computer gave no random number; nothing changed"),
            Self::BadName => write!(f, "a webhook's name is 1 to {MAX_NAME} letters, digits, - and _"),
            Self::BadRoom => f.write_str("name the room by its short name, as crewcraft service rooms prints it"),
            Self::BadPlace => write!(f, "--text takes a JSON pointer, such as /alert/title, at most {MAX_PLACES} of them"),
            Self::Taken => f.write_str("there is a webhook of that name; remove it first, or choose another name"),
            Self::TooMany => write!(f, "a service has {MAX_WEBHOOKS} webhooks at most"),
            Self::NoneOfThatName => f.write_str("there is no webhook of that name"),
            Self::NotLocal => f.write_str(
                "others could reach that address, and what is sent to it is not encrypted. Listen on 127.0.0.1, or add --behind-proxy when a \
                 proxy with a certificate stands in front of it and nothing else can reach it",
            ),
            Self::Listen(kind) => write!(f, "that address could not be listened on ({kind})"),
        }
    }
}

impl std::error::Error for WebhookError {}

fn not_ours() -> WebhookError {
    WebhookError::File(io::ErrorKind::InvalidData)
}

/// The webhooks of the service whose record is in `store_dir`, by name.
pub fn list(store_dir: &Path) -> Result<Vec<Webhook>, WebhookError> {
    if !store_dir.is_dir() {
        return Err(WebhookError::Service(ServiceError::NoStore));
    }
    let mut text = Vec::new();
    match std::fs::File::open(store_dir.join(FILE)) {
        Ok(file) => file.take(MAX_FILE + 1).read_to_end(&mut text).map_err(|error| WebhookError::File(error.kind()))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(WebhookError::File(error.kind())),
    };
    if text.len() as u64 > MAX_FILE {
        return Err(not_ours());
    }
    let kept: Value = serde_json::from_slice(&text).map_err(|_| not_ours())?;
    let read = |one: &Value| {
        let text = |field: &str| one.get(field)?.as_str().map(str::to_owned);
        let places = one.get("places")?.as_array()?.iter().map(|place| place.as_str().map(str::to_owned)).collect::<Option<_>>()?;
        Some(Webhook { name: text("name")?, room: text("room")?, places, hash: text("hash")? })
    };
    kept.get("webhooks").and_then(Value::as_array).and_then(|all| all.iter().map(read).collect()).ok_or_else(not_ours)
}

fn keep(store_dir: &Path, webhooks: &[Webhook]) -> Result<(), WebhookError> {
    let one = |webhook: &Webhook| json!({ "name": webhook.name, "room": webhook.room, "places": webhook.places, "hash": webhook.hash });
    let text = json!({ "webhooks": webhooks.iter().map(one).collect::<Vec<_>>() }).to_string();
    unsent_file::replace(store_dir, FILE, text.as_bytes()).map_err(|error| WebhookError::NotKept(error.kind()))
}

/// Make a webhook that posts in `room`, and the end of its address, which nothing shows again. `places`: see `Webhook`.
pub fn add(store_dir: &Path, name: &str, room: &str, places: &[String]) -> Result<String, WebhookError> {
    let is_name = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    if !(1..=MAX_NAME).contains(&name.len()) || !name.bytes().all(is_name) {
        return Err(WebhookError::BadName);
    }
    if room.is_empty() || room.len() > crewcraft_proto::message::MAX_NAME || room.chars().any(|c| c.is_control() || c == ' ') {
        return Err(WebhookError::BadRoom);
    }
    if places.len() > MAX_PLACES || places.iter().any(|place| !place.starts_with('/') || place.len() > MAX_NAME * 4) {
        return Err(WebhookError::BadPlace);
    }
    let mut webhooks = list(store_dir)?;
    if webhooks.iter().any(|webhook| webhook.name == name) {
        return Err(WebhookError::Taken);
    }
    if webhooks.len() >= MAX_WEBHOOKS {
        return Err(WebhookError::TooMany);
    }
    let end = crewcraft_dav::secret().map_err(|_| WebhookError::NoRandom)?;
    webhooks.push(Webhook { name: name.to_owned(), room: room.to_owned(), places: places.to_vec(), hash: hash(&end) });
    webhooks.sort_by(|one, other| one.name.cmp(&other.name));
    keep(store_dir, &webhooks)?;
    Ok(end)
}

/// Take back the webhook called `name`: its address does nothing from here on, also where it is listened for now.
pub fn remove(store_dir: &Path, name: &str) -> Result<(), WebhookError> {
    let mut webhooks = list(store_dir)?;
    let before = webhooks.len();
    webhooks.retain(|webhook| webhook.name != name);
    if webhooks.len() == before {
        return Err(WebhookError::NoneOfThatName);
    }
    keep(store_dir, &webhooks)
}

fn hash(end: &str) -> String {
    Sha256::digest(end.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What a log should have. Never what a message says, nor an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The webhook of this name was used: the message, or why there is none.
    Used(String, Result<Posted, String>),
    /// The webhooks could not be read, so a request was closed.
    Unread(WebhookError),
    /// The chat server answered this service: asked at the start, and once a day.
    Admitted,
    /// It did not, so what is sent now would not be posted.
    NotAdmitted(ServiceError),
    Certificate(Certificate),
}

/// Whether `address` may be listened on: only this computer reaches it, or `behind_proxy`.
pub fn listen(address: SocketAddr, behind_proxy: bool) -> Result<TcpListener, WebhookError> {
    if !address.ip().is_loopback() && !behind_proxy {
        return Err(WebhookError::NotLocal);
    }
    TcpListener::bind(address).map_err(|error| WebhookError::Listen(error.kind()))
}

/// Post what comes in on `listener` for the webhooks of the service whose record is in `store_dir`, until the program is
/// stopped. `timeout` bounds each answer of the chat server.
pub fn serve(listener: &TcpListener, store_dir: &Path, timeout: Duration, note: impl Fn(Note) + Send + Sync + 'static) {
    let desk = Arc::new(Desk { store: store_dir.to_owned(), timeout, posting: Mutex::new(()), note: Box::new(note) });
    let shown = Arc::clone(&desk);
    let _ = std::thread::Builder::new().name("webhook-service".to_owned()).spawn(move || {
        loop {
            std::thread::sleep(if shown.show() { SHOWS.0 } else { SHOWS.1 });
        }
    });
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            // Such as no more files open: not again at once.
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_AT_ONCE {
            open.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (desk, open_there) = (Arc::clone(&desk), Arc::clone(&open));
        let started = std::thread::Builder::new().name("webhook".to_owned()).spawn(move || {
            let _ = desk.one(&stream);
            let _ = stream.shutdown(std::net::Shutdown::Both);
            open_there.fetch_sub(1, Ordering::SeqCst);
        });
        if started.is_err() {
            open.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

struct Desk {
    store: std::path::PathBuf,
    timeout: Duration,
    /// One at a time: a service has one connection's worth of posts a second, and one certificate to renew.
    posting: Mutex<()>,
    note: Box<dyn Fn(Note) + Send + Sync>,
}

/// A connection that gives nothing more after `until`, however slowly it goes on sending.
struct Timed<'a> {
    stream: &'a TcpStream,
    until: Instant,
}

impl Read for Timed<'_> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let left = self.until.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()).ok_or(io::ErrorKind::TimedOut)?;
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(into)
    }
}

impl Desk {
    /// Whether the chat server answers the service. Its certificate is renewed when that is due.
    fn show(&self) -> bool {
        let shown = {
            let _one = self.posting.lock().unwrap_or_else(PoisonError::into_inner);
            service_cli::check_keeping(&self.store, self.timeout)
        };
        match shown {
            Ok((_, certificate)) => {
                (self.note)(Note::Admitted);
                self.note_certificate(certificate);
                true
            }
            Err(error) => {
                (self.note)(Note::NotAdmitted(error));
                false
            }
        }
    }

    fn note_certificate(&self, certificate: Certificate) {
        if certificate != Certificate::NotDue {
            (self.note)(Note::Certificate(certificate));
        }
    }

    /// Read the one request of `stream` and answer it, or close it without a word.
    fn one(&self, stream: &TcpStream) -> io::Result<()> {
        stream.set_write_timeout(Some(ARRIVES))?;
        let mut from = BufReader::new(Timed { stream, until: Instant::now() + ARRIVES });
        let Ok(Some(head)) = read_head(&mut from)? else { return Ok(()) };
        // A browser says for which page it asks; no program that sends a webhook does.
        if head.has("Origin") || head.has("Sec-Fetch-") {
            return Ok(());
        }
        let asked = hash(head.target.split('?').next().unwrap_or_default().trim_start_matches('/'));
        let webhook = match list(&self.store) {
            Ok(webhooks) => webhooks.into_iter().find(|webhook| webhook.hash == asked),
            Err(error) => {
                (self.note)(Note::Unread(error));
                None
            }
        };
        let Some(webhook) = webhook else { return Ok(()) };
        let mut to = BufWriter::new(stream);
        // From here on the sender is one we gave an address, who may read what is wrong.
        let answer = if head.method == "POST" {
            match Body::of(&head, &mut from) {
                Ok(mut body) => {
                    if head.header("Expect").is_some_and(|value| value.eq_ignore_ascii_case("100-continue")) {
                        io::Write::write_all(&mut to, b"HTTP/1.1 100 Continue\r\n\r\n")?;
                        io::Write::flush(&mut to)?;
                    }
                    let mut bytes = Vec::new();
                    body.by_ref().take(MAX_BODY + 1).read_to_end(&mut bytes)?;
                    if bytes.len() as u64 > MAX_BODY {
                        // A sender reads the answer once it has sent everything, or some of it.
                        io::copy(&mut body.take(MAX_BODY * 4), &mut io::sink())?;
                    }
                    let kind = kind_of(head.header("Content-Type").unwrap_or_default());
                    self.post(&webhook, head.header("Idempotency-Key"), &kind, bytes)
                }
                Err(bad) => Answer::only(bad.0),
            }
        } else {
            wrong(405, "send it with POST").with("Allow", "POST".to_owned())
        };
        answer.write(&mut to, false, head.method != "HEAD")
    }

    fn post(&self, webhook: &Webhook, key: Option<&str>, kind: &str, bytes: Vec<u8>) -> Answer {
        if bytes.len() as u64 > MAX_BODY {
            return self.refuse(webhook, 413, "that is too much for one message");
        }
        // What some programs send unless told otherwise: its fields would be posted as they are sent.
        if kind == "application/x-www-form-urlencoded" || kind == "multipart/form-data" {
            return self.refuse(webhook, 415, "send it with Content-Type: text/plain or application/json, not as a form");
        }
        let is_json = kind == "application/json" || kind.ends_with("+json");
        let text = match text_of(webhook, is_json, bytes) {
            Ok(text) => text,
            Err(why) => return self.refuse(webhook, 400, &why),
        };
        // Under the webhook's own hash, so that no sender's key meets another one's, or one the service uses itself.
        let key = match key.filter(|key| !key.is_empty()) {
            Some(key) => hash(&format!("{} {key}", webhook.hash)),
            None => match crewcraft_dav::secret() {
                Ok(key) => key,
                Err(_) => return self.refuse(webhook, 503, "this computer gave no random number; send it again"),
            },
        };
        let posted = {
            let _one = self.posting.lock().unwrap_or_else(PoisonError::into_inner);
            service_cli::post_keeping(&self.store, &webhook.room, &key, &text, self.timeout)
        };
        match posted {
            Ok((posted, certificate)) => {
                (self.note)(Note::Used(webhook.name.clone(), Ok(posted)));
                self.note_certificate(certificate);
                Answer::json(200, json!({ "message": posted.cursor, "found": posted.found }).to_string())
            }
            Err(error) => {
                // What the chat server is, and why it does not answer, is for the log and not for the sender.
                let (status, says) = match error {
                    ServiceError::NotPosted(E_BAD_TEXT) => (400, "the text is empty or too long for one message"),
                    ServiceError::NotPosted(E_CONFLICT) => (409, "that Idempotency-Key was used for another text"),
                    ServiceError::NotPosted(E_RATE_LIMITED) => (429, "too many messages in a short time; send it again in a moment"),
                    ServiceError::NotPosted(_) => (403, "the room takes no messages from here"),
                    ServiceError::Link(LinkError::Unsendable) => (400, "the text is too long for one message"),
                    _ => (503, "the message may not be there; send it again, with the same Idempotency-Key if it has one"),
                };
                (self.note)(Note::Used(webhook.name.clone(), Err(error.to_string())));
                wrong(status, says)
            }
        }
    }

    fn refuse(&self, webhook: &Webhook, status: u16, why: &str) -> Answer {
        (self.note)(Note::Used(webhook.name.clone(), Err(why.to_owned())));
        wrong(status, why)
    }
}

fn wrong(status: u16, why: &str) -> Answer {
    Answer::json(status, json!({ "error": why }).to_string())
}

/// A content type without what may stand after it.
fn kind_of(content_type: &str) -> String {
    content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase()
}

/// What the message says: the text at the webhook's places in what was sent, or all that was sent when it is no JSON.
fn text_of(webhook: &Webhook, is_json: bool, bytes: Vec<u8>) -> Result<String, String> {
    let text = String::from_utf8(bytes).map_err(|_| "the text is not UTF-8".to_owned())?;
    if !is_json {
        return Ok(text);
    }
    let sent: Value = serde_json::from_str(&text).map_err(|_| "that is not JSON".to_owned())?;
    let at = |place: &str| match sent.pointer(place) {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    };
    let usual = ["/text".to_owned()];
    let places = if webhook.places.is_empty() { &usual[..] } else { &webhook.places };
    let found: Vec<String> = places.iter().filter_map(|place| at(place)).filter(|text| !text.trim().is_empty()).collect();
    if found.is_empty() { Err(format!("there is no text at {}", places.join(", "))) } else { Ok(found.join("\n")) }
}
