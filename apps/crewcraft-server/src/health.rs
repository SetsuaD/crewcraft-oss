//! `crewcraft-server health`: does the running server still have everything it depends on? Task T241.
//!
//! Owns: the checks, what each one reports, and the JSON report. The running server makes the checks only it can make
//! (`HealthProbe::run`, asked over the control socket): its two stores, a real write and read in the data directory,
//! the audit log (task T620k), and, when they are configured, the identity provider and the external authorizer
//! (`identity.toml`), the media server (`media.toml`, task T491) and the service feedback is passed on to
//! (`feedback.toml`, task T506). The command makes the one that has to come from outside the server (`listener`): its own listen address, tried from this machine, completes a
//! TLS handshake with a certificate clients accept. DNS, port forwarding and firewalls are not covered.
//! Does not own: the control socket's format (`control`), how the provider and the authorizer are asked
//! (`external_signin`), what the media server is asked (`media_check`).
//! Called by: `control` (the server's side) and `main` (the command).
//!
//! Nothing here is reachable from the network: the checks write to disk and call other systems, so only the server's
//! own account may ask for them.
//!
//! The write goes to a small journal of its own beside the stores, never into them: a check that runs every few minutes
//! must neither grow a journal that is replayed at every start nor be able to damage one. So it shows that the disk
//! takes and returns a record; a store whose own last write failed says so itself.
//!
//! The report also carries, beside the checks, how many requests of service accounts the server refused since it
//! started (task T620j, `service_refusals`). That is for whoever reads the report; it fails nothing.
//!
//! Every wait on the server's side shares one deadline (`CHECK_WAIT`), because the report matters most when something hangs: a check that has
//! not finished by then is reported as such, and the others are still reported.

use std::fmt;
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use crewcraft_server_core::account_store::AccountStore;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::journal::Journal;
use crewcraft_tls::DeadlineSocket;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConnection, RootCertStore};
use serde_json::{Map, Value, json};

use crate::audit_file::Audit;
use crate::external_signin::ExternalSignIn;
use crate::feedback::FeedbackDesk;
use crate::guest_lab::public::GuestCertificate;
use crate::lab_installation::{ACCOUNTS, ROOMS};
use crate::media_check::MediaCheck;
use crate::server_install::{self, ServerConfig};
use crate::service_refusals::{ServiceRefusals, Shown};

/// The file the disk check writes, in the data directory. It is removed again after each check.
pub const PROBE_FILE: &str = "health.probe";
/// How long the server takes over all its checks together. Inside the control socket's exchange budget
/// (`control::EXCHANGE_TIMEOUT`), so the report always gets back.
pub const CHECK_WAIT: Duration = Duration::from_secs(7);
/// How often a store that is in use is tried again.
const LOCK_RETRY: Duration = Duration::from_millis(5);
/// How long the command waits for the listener's handshake.
pub const LISTENER_WAIT: Duration = Duration::from_secs(5);
/// The longest detail in a report, in characters. It keeps the server's report inside one control message.
const MAX_DETAIL: usize = 240;
/// The longest detail of the audit log's check. Shorter, so that the whole report still fits one control message.
pub(crate) const MAX_AUDIT_DETAIL: usize = 100;
/// The most bytes of the report that service accounts' refusals take, so that it still fits one control message with
/// every check failing at full length. Services that do not fit are counted instead of shown.
pub const REFUSALS_BYTES: usize = 600;

/// What one check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Ok,
    /// This server is not set up to use it, so nothing was checked.
    NotConfigured,
    Failing(String),
}

impl From<Result<(), String>> for State {
    fn from(result: Result<(), String>) -> Self {
        match result {
            Ok(()) => State::Ok,
            Err(why) => State::Failing(why),
        }
    }
}

/// Every check's result, by name, and the refusals of service accounts when a running server reported them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    checks: Vec<(String, State)>,
    refusals: Option<Shown>,
}

impl Report {
    pub fn add(&mut self, name: &str, state: impl Into<State>) {
        let state = match state.into() {
            // Details can quote what another system answered: keep them short, printable and on one line.
            State::Failing(why) => {
                State::Failing(why.chars().take(MAX_DETAIL).map(|c| if c == ' ' || c.is_ascii_graphic() { c } else { '?' }).collect())
            }
            other => other,
        };
        self.checks.push((name.to_owned(), state));
    }

    /// The refusals of service accounts a running server counted (task T620j).
    pub fn set_service_refusals(&mut self, refusals: Shown) {
        self.refusals = Some(refusals);
    }

    pub fn service_refusals(&self) -> Option<&Shown> {
        self.refusals.as_ref()
    }

    /// The names of the checks that failed.
    pub fn failing(&self) -> Vec<&str> {
        self.checks.iter().filter(|(_, state)| matches!(state, State::Failing(_))).map(|(name, _)| name.as_str()).collect()
    }

    /// The checks as a JSON object: each name with its `state`, and the `detail` of a failure.
    fn checks(&self) -> Value {
        let checks = self.checks.iter().map(|(name, state)| {
            let value = match state {
                State::Ok => json!({"state": "ok"}),
                State::NotConfigured => json!({"state": "not configured"}),
                State::Failing(why) => json!({"state": "failing", "detail": why}),
            };
            (name.clone(), value)
        });
        Value::Object(checks.collect::<Map<_, _>>())
    }

    /// The checks alone, as the server sends them to the command.
    pub fn encode(&self) -> String {
        self.checks().to_string()
    }

    /// Read what `encode` wrote. Anything else is refused: an answer that cannot be read is never taken for health.
    pub fn decode(text: &str) -> io::Result<Self> {
        let malformed = || io::Error::new(io::ErrorKind::InvalidData, "the running server sent an unreadable health report");
        let Ok(Value::Object(checks)) = serde_json::from_str(text) else { return Err(malformed()) };
        if checks.is_empty() {
            return Err(malformed());
        }
        let mut report = Self::default();
        for (name, check) in &checks {
            let state = match check.get("state").and_then(Value::as_str) {
                Some("ok") => State::Ok,
                Some("not configured") => State::NotConfigured,
                Some("failing") => State::Failing(check.get("detail").and_then(Value::as_str).unwrap_or("no detail").to_owned()),
                _ => return Err(malformed()),
            };
            report.add(name, state);
        }
        Ok(report)
    }
}

/// The report the command prints: one line of JSON.
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let status = if self.failing().is_empty() { "ok" } else { "failing" };
        let mut report = json!({"status": status, "checks": self.checks()});
        // Only what a running server reported: with no answer from it, nothing is known, which is not "none".
        if let (Some(refusals), Some(fields)) = (&self.refusals, report.as_object_mut()) {
            fields.insert("service_refusals".to_owned(), refusals.json());
            fields.insert("service_refusals_not_shown".to_owned(), json!(refusals.not_shown));
        }
        write!(f, "{report}")
    }
}

/// The running server's side.
pub struct HealthProbe {
    data: PathBuf,
    external: Option<Arc<ExternalSignIn>>,
    media: Option<Arc<MediaCheck>>,
    disk: Background,
    provider: Background,
    authorizer: Background,
    media_server: Background,
    feedback_service: Background,
    /// Where what people say about the app goes (task T506).
    feedback: Option<Arc<FeedbackDesk>>,
    refusals: Option<Arc<ServiceRefusals>>,
    audit: Option<Arc<Audit>>,
    /// What guests' browsers see (task T370p).
    guests: Option<Arc<GuestCertificate>>,
}

impl HealthProbe {
    pub fn new(data: &Path, external: Option<Arc<ExternalSignIn>>) -> Self {
        let (disk, provider, authorizer, media_server, feedback_service) = Default::default();
        Self {
            data: data.to_path_buf(),
            external,
            media: None,
            disk,
            provider,
            authorizer,
            media_server,
            feedback_service,
            feedback: None,
            refusals: None,
            audit: None,
            guests: None,
        }
    }

    /// Also report the refused requests of service accounts counted in `refusals` (task T620j).
    pub fn with_service_refusals(mut self, refusals: Arc<ServiceRefusals>) -> Self {
        self.refusals = Some(refusals);
        self
    }

    /// Also check that what people say about the app can be passed on to `feedback` (task T506).
    pub fn with_feedback(mut self, feedback: Option<Arc<FeedbackDesk>>) -> Self {
        self.feedback = feedback;
        self
    }

    /// Also check that administrative actions can be, and were, recorded in `audit` (task T620k).
    pub fn with_audit(mut self, audit: Arc<Audit>) -> Self {
        self.audit = Some(audit);
        self
    }

    /// Also look at the certificate of the guests' entrance (task T370p).
    pub fn with_guests(mut self, certificate: Option<Arc<GuestCertificate>>) -> Self {
        self.guests = certificate;
        self
    }

    /// Also ask the media server whether people can join calls (task T491).
    pub fn with_media(mut self, media: Option<Arc<MediaCheck>>) -> Self {
        self.media = media;
        self
    }

    /// Make every check within `CHECK_WAIT`. No store is locked while the disk or another system is waited for.
    pub fn run(&mut self, accounts: &Mutex<AccountStore>, rooms: &Mutex<DurableServer>, now_ms: u64) -> Report {
        let deadline = Instant::now() + CHECK_WAIT;
        let probe = self.data.join(PROBE_FILE);
        self.disk.start(move || check_disk(&probe, now_ms));
        let external = self.external.as_ref();
        if let Some(asked) = external.cloned() {
            self.provider.start(move || asked.check_provider());
        }
        let deciding = external.filter(|external| external.authorizer().is_some());
        if let Some(asked) = deciding.cloned() {
            self.authorizer.start(move || asked.check_authorizer());
        }
        if let Some(asked) = self.media.clone() {
            self.media_server.start(move || asked.run(now_ms));
        }
        if let Some(asked) = self.feedback.clone() {
            self.feedback_service.start(move || asked.check());
        }
        let mut report = Report::default();
        let look = |store: &AccountStore| (store.writable(), store.journal_size(), store.journal_metadata());
        report.add("accounts", check_store(accounts, &self.data.join(ACCOUNTS), deadline, look));
        let look = |store: &DurableServer| (store.healthy(), store.journal_size(), store.journal_metadata());
        report.add("rooms", check_store(rooms, &self.data.join(ROOMS), deadline, look));
        report.add("disk", self.disk.wait(deadline));
        if let Some(audit) = &self.audit {
            let checked = lock_until(audit.shared(), deadline).and_then(|audit| audit.check());
            report.add("audit", checked.map_err(|why| why.chars().take(MAX_AUDIT_DETAIL).collect::<String>()));
        }
        report.add("identity_provider", if external.is_some() { self.provider.wait(deadline).into() } else { State::NotConfigured });
        report.add("authorizer", if deciding.is_some() { self.authorizer.wait(deadline).into() } else { State::NotConfigured });
        report.add("media_server", if self.media.is_some() { self.media_server.wait(deadline).into() } else { State::NotConfigured });
        report.add("feedback", if self.feedback.is_some() { self.feedback_service.wait(deadline).into() } else { State::NotConfigured });
        report.add("guest_entrance", self.guests.as_ref().map_or(State::NotConfigured, |guests| guests.check(now_ms).into()));
        if let Some(refusals) = &self.refusals {
            report.set_service_refusals(refusals.shown(REFUSALS_BYTES));
        }
        report
    }
}

/// A live store is healthy when its last write reached the disk, and the file at its path is still the one it has open,
/// as long as what it wrote. A file deleted, replaced or cut short under the running server would lose changes at the
/// next start, and nothing else would show it until then. `look` returns whether the store takes changes, how many
/// bytes it wrote, and its open file.
fn check_store<S>(
    store: &Mutex<S>,
    journal: &Path,
    deadline: Instant,
    look: impl FnOnce(&S) -> (bool, u64, io::Result<fs::Metadata>),
) -> Result<(), String> {
    let store = lock_until(store, deadline)?;
    let (writable, size, open) = look(&store);
    if !writable {
        return Err("its last change could not be written to disk; if that goes on, restart the server".to_owned());
    }
    let unreadable = |error: io::Error| format!("its journal cannot be read: {}", error.kind());
    // With the lock held, so no append is halfway.
    let (open, on_disk) = (open.map_err(unreadable)?, fs::symlink_metadata(journal).map_err(unreadable)?);
    if !on_disk.is_file() || !same_file(&open, &on_disk) {
        return Err("its journal on disk was replaced; the server still writes to the old file, so stop it before anything else".to_owned());
    }
    if on_disk.len() != size {
        return Err(format!("its journal on disk has {} bytes and the server wrote {size}", on_disk.len()));
    }
    Ok(())
}

/// Lock `store`, giving up at `deadline`: a request that holds it while it waits for another system must not cost the
/// whole report.
fn lock_until<S>(store: &Mutex<S>, deadline: Instant) -> Result<MutexGuard<'_, S>, String> {
    loop {
        match store.try_lock() {
            Ok(store) => return Ok(store),
            Err(TryLockError::Poisoned(_)) => return Err("a request failed while changing it; restart the server".to_owned()),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => thread::sleep(LOCK_RETRY),
            Err(TryLockError::WouldBlock) => return Err(format!("in use by another request for {} seconds", CHECK_WAIT.as_secs())),
        }
    }
}

#[cfg(unix)]
fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

/// The standard library has no stable file identity here; the size is still compared.
#[cfg(not(unix))]
fn same_file(_: &fs::Metadata, _: &fs::Metadata) -> bool {
    true
}

/// Write a record through the journal code the stores use, synced to disk, and read it back from a newly opened file.
fn check_disk(path: &Path, now_ms: u64) -> Result<(), String> {
    let remove = || match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(format!("cannot remove {PROBE_FILE}: {}", error.kind())),
        _ => Ok(()),
    };
    // One left by a server that stopped in the middle of a check.
    remove()?;
    let record = format!("health {now_ms}").into_bytes();
    let written = Journal::open(path).and_then(|(mut journal, _)| journal.append(&record)).map_err(|error| format!("cannot write: {error:?}"));
    let read = written.and_then(|()| Journal::open(path).map_err(|error| format!("cannot read back: {error:?}")));
    let removed = remove();
    let (_, records) = read?;
    if records != [record] {
        return Err("what was read back is not what was written".to_owned());
    }
    removed
}

/// One check that waits on the disk or another system, on a thread of its own so that one that hangs cannot hold up the
/// control socket or stopping the server. At most one runs at a time: while one is still waiting, the next request waits on that one.
#[derive(Default)]
struct Background(Option<Receiver<Result<(), String>>>);

impl Background {
    fn start(&mut self, check: impl FnOnce() -> Result<(), String> + Send + 'static) {
        if self.0.as_ref().is_some_and(|running| matches!(running.try_recv(), Err(TryRecvError::Empty))) {
            return;
        }
        let (send, receive) = mpsc::channel();
        let started = thread::Builder::new().name("health".into()).spawn(move || {
            let _ = send.send(check());
        });
        self.0 = started.is_ok().then_some(receive);
    }

    fn wait(&mut self, deadline: Instant) -> Result<(), String> {
        let Some(running) = &self.0 else { return Err("the check could not be started".to_owned()) };
        match running.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            // Still waiting: keep it, so the next request does not start another.
            Err(RecvTimeoutError::Timeout) => Err(format!("no answer within {} seconds", CHECK_WAIT.as_secs())),
            Err(RecvTimeoutError::Disconnected) => {
                self.0 = None;
                Err("the check stopped without an answer".to_owned())
            }
            Ok(result) => {
                self.0 = None;
                result
            }
        }
    }
}

/// Connect to the server the way a client does and complete a TLS handshake that verifies its certificate against the
/// installation's root and name. No client certificate is presented, so the server then closes the connection: nothing
/// is ever sent or read inside it.
pub fn check_listener(data: &Path, config: &ServerConfig) -> Result<(), String> {
    let root = server_install::read_root(data).map_err(|error| format!("cannot read the server's root certificate: {error}"))?;
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(root)).map_err(|_| "the server's root certificate is not valid".to_owned())?;
    let tls = crewcraft_tls::client_config(roots, None).map_err(|error| error.to_string())?;
    let name = ServerName::try_from(config.name.certificate_name()).map_err(|_| "the server's name is not valid".to_owned())?;
    let address = reachable_at(config.listen);
    let deadline = Instant::now() + LISTENER_WAIT;
    let tcp = TcpStream::connect_timeout(&address, LISTENER_WAIT).map_err(|error| format!("cannot connect to {address}: {}", error.kind()))?;
    let mut socket = DeadlineSocket::new(tcp, deadline);
    let mut connection = ClientConnection::new(tls, name).map_err(|error| error.to_string())?;
    while connection.is_handshaking() {
        connection.complete_io(&mut socket).map_err(|error| format!("no TLS handshake at {address}: {error}"))?;
    }
    Ok(())
}

/// Where this machine reaches a listener bound to `listen`: every interface includes loopback.
fn reachable_at(mut listen: SocketAddr) -> SocketAddr {
    match listen.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => listen.set_ip(Ipv4Addr::LOCALHOST.into()),
        IpAddr::V6(ip) if ip.is_unspecified() => listen.set_ip(Ipv6Addr::LOCALHOST.into()),
        // Unchanged, with the interface a link-local IPv6 address needs.
        _ => {}
    }
    listen
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn soon() -> Instant {
        Instant::now() + Duration::from_millis(50)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("crewcraft-health-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn a_store_that_refuses_changes_or_stays_in_use_fails_though_its_file_is_fine() {
        let dir = scratch("store");
        let path = dir.join("journal");
        fs::write(&path, "abc").unwrap();
        let store = Arc::new(Mutex::new(()));
        let check = |writable| check_store(&store, &path, soon(), |()| (writable, 3, fs::metadata(&path)));
        assert_eq!(check(true), Ok(()));
        assert!(check(false).is_err());
        let held = store.lock().unwrap();
        assert!(check(true).is_err(), "gives up on a store another request keeps");
        drop(held);
        let broken = store.clone();
        let _ = thread::spawn(move || {
            let _held = broken.lock();
            panic!("a request failed while it held the store");
        })
        .join();
        assert!(check(true).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_disk_check_needs_the_write_to_work() {
        let dir = scratch("disk");
        assert_eq!(check_disk(&dir.join(PROBE_FILE), 1), Ok(()));
        assert!(check_disk(&dir.join("absent").join(PROBE_FILE), 1).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_check_that_hangs_is_not_started_again() {
        let (release, wait) = mpsc::channel::<()>();
        let mut check = Background::default();
        check.start(move || wait.recv().map_err(|error| error.to_string()));
        assert!(check.wait(soon()).is_err());
        check.start(|| panic!("a second check while the first still waits"));
        release.send(()).unwrap();
        assert_eq!(check.wait(Instant::now() + Duration::from_secs(10)), Ok(()), "the first check's own answer");
    }

    #[test]
    fn the_listener_is_reached_where_it_listens() {
        for (listen, at) in [("0.0.0.0:7443", "127.0.0.1:7443"), ("[::]:7443", "[::1]:7443"), ("[fe80::1%2]:7443", "[fe80::1%2]:7443")] {
            assert_eq!(reachable_at(listen.parse().unwrap()), at.parse().unwrap());
        }
    }
}
