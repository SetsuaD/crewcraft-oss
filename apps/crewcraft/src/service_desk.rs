//! A service that waits for what other programs send it (tasks T564 and T636): what webhooks and mail have in common.
//!
//! Owns: taking the connections, a few at a time; showing the service to the chat server once a day, so that its certificate is
//! renewed also when nothing is sent; one post at a time; and what a log is told. Called by `service_webhook` and
//! `service_mail`. Calls `service_cli`.

use std::io::{self, Read};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::service_cli::{self, Certificate, Posted, ServiceError};

/// How often the service shows itself to the chat server, so that its certificate is renewed also when nothing is sent;
/// and how soon again after that failed.
const SHOWS: (Duration, Duration) = (Duration::from_secs(24 * 60 * 60), Duration::from_secs(60 * 60));

/// What a log should have. Never what a message says, nor the address of a webhook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The webhook of this name, or the mail address, was used: the message, or why there is none.
    Used(String, Result<Posted, String>),
    /// Whoever asked was sent away before anything was read, and why: such as that `webhooks.json` cannot be read.
    Unread(String),
    /// The chat server answered this service: asked at the start, and once a day.
    Admitted,
    /// It did not, so what is sent now would not be posted.
    NotAdmitted(ServiceError),
    Certificate(Certificate),
}

/// The longest file of what a service listens for.
const MAX_KEPT: u64 = 1024 * 1024;

/// The JSON in the file `name` of the store folder. None when there is no such file yet.
pub(crate) fn kept(store_dir: &Path, name: &str) -> Result<Option<Value>, io::ErrorKind> {
    let mut text = Vec::new();
    match std::fs::File::open(store_dir.join(name)) {
        Ok(file) => file.take(MAX_KEPT + 1).read_to_end(&mut text).map_err(|error| error.kind())?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.kind()),
    };
    if text.len() as u64 > MAX_KEPT {
        return Err(io::ErrorKind::InvalidData);
    }
    serde_json::from_slice(&text).map(Some).map_err(|_| io::ErrorKind::InvalidData)
}

pub(crate) struct Desk {
    /// The service's store folder.
    pub(crate) store: PathBuf,
    /// Bounds each answer of the chat server.
    pub(crate) timeout: Duration,
    /// One at a time: a service has one connection's worth of posts a second, and one certificate to renew.
    posting: Mutex<()>,
    note: Box<dyn Fn(Note) + Send + Sync>,
}

/// One of the connections there may be at a time. It is free again however this one ends.
struct Place(Arc<AtomicUsize>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A connection that gives nothing more after a while, however slowly it goes on sending.
pub(crate) struct Timed<'a> {
    stream: &'a TcpStream,
    until: Instant,
}

impl<'a> Timed<'a> {
    pub(crate) fn new(stream: &'a TcpStream, left: Duration) -> Self {
        Self { stream, until: Instant::now() + left }
    }
}

impl Read for Timed<'_> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let left = self.until.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()).ok_or(io::ErrorKind::TimedOut)?;
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(into)
    }
}

impl Desk {
    pub(crate) fn new(store_dir: &Path, timeout: Duration, note: impl Fn(Note) + Send + Sync + 'static) -> Self {
        Self { store: store_dir.to_owned(), timeout, posting: Mutex::new(()), note: Box::new(note) }
    }

    /// Give each connection of `listener` to `one`, at most `most` at a time and others closed at once, until the program is
    /// stopped.
    pub(crate) fn serve(self, listener: &TcpListener, most: usize, one: impl Fn(&Self, &TcpStream) + Send + Sync + 'static) {
        let (desk, one) = (Arc::new(self), Arc::new(one));
        let shown = Arc::clone(&desk);
        let _ = std::thread::Builder::new().name("service-shown".to_owned()).spawn(move || {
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
            if open.fetch_add(1, Ordering::SeqCst) >= most {
                open.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let (desk, one, place) = (Arc::clone(&desk), Arc::clone(&one), Place(Arc::clone(&open)));
            // Without a thread, its place goes with what it was to run.
            let _ = std::thread::Builder::new().name("service-asked".to_owned()).spawn(move || {
                let _place = place;
                one(&desk, &stream);
                let _ = stream.shutdown(Shutdown::Both);
            });
        }
    }

    pub(crate) fn note(&self, note: Note) {
        (self.note)(note);
    }

    /// Hold this while posting.
    pub(crate) fn alone(&self) -> MutexGuard<'_, ()> {
        self.posting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the chat server answers the service. Its certificate is renewed when that is due.
    fn show(&self) -> bool {
        let shown = {
            let _one = self.alone();
            service_cli::check_keeping(&self.store, self.timeout)
        };
        match shown {
            Ok((_, certificate)) => {
                self.note(Note::Admitted);
                self.note_certificate(certificate);
                true
            }
            Err(error) => {
                self.note(Note::NotAdmitted(error));
                false
            }
        }
    }

    pub(crate) fn note_certificate(&self, certificate: Certificate) {
        if certificate != Certificate::NotDue {
            self.note(Note::Certificate(certificate));
        }
    }
}
