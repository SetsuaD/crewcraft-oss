//! T489: a backup taken while people use the server opens as a server of its own, with everything that was said and sent
//! until then and nothing after; a damaged source is said, and never becomes a backup that looks whole.
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_client_core::room_view::Shown;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_MORE, FEATURE_READ_STATE};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server::server_install::ServerConfig;
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic direct message password";
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";
const CY: &str = "cy@example.org";
/// Invited, but never joined: no account.
const DEE: &str = "dee@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn clock_now(clock: &AtomicU64) -> u64 {
    wall_ms().max(clock.load(Ordering::SeqCst))
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("crewcraft-t487-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct TestEnvironment {
    clock: Arc<AtomicU64>,
    secrets: VecDeque<[u8; 20]>,
}

impl Environment for TestEnvironment {
    fn now_ms(&self) -> u64 {
        clock_now(&self.clock)
    }

    fn totp_secret(&mut self) -> Option<[u8; 20]> {
        self.secrets.pop_front()
    }
}

struct Running {
    address: SocketAddr,
    clock: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<io::Result<()>>>,
}

impl Running {
    fn advance(&self, milliseconds: u64) {
        self.clock.store(clock_now(&self.clock).saturating_add(milliseconds), Ordering::SeqCst);
    }

    fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.take().unwrap().join().unwrap().unwrap();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn start(state: LabInstallation, now_ms: u64, features: u32, secrets: Vec<[u8; 20]>) -> Running {
    start_at("127.0.0.1:0", state, now_ms, features, secrets)
}

/// As `start`, listening where a server that stopped was listening.
fn start_at(address: &str, state: LabInstallation, now_ms: u64, features: u32, secrets: Vec<[u8; 20]>) -> Running {
    let options = LabOptions {
        address: address.parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "members test".into() },
    };
    let clock = Arc::new(AtomicU64::new(wall_ms()));
    let server_clock = clock.clone();
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
    let address = server.local_addr().unwrap();
    clock.store(now_ms, Ordering::SeqCst);
    let environment = TestEnvironment { clock: clock.clone(), secrets: VecDeque::from(secrets) };
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let thread = thread::spawn(move || server.serve(&shutdown, |accounts, issuer| Ok(bootstrap_handler(accounts, issuer, environment))));
    Running { address, clock, stop, thread: Some(thread) }
}

struct Person {
    email: &'static str,
    secret: [u8; 20],
    invitation: EnrollmentCode,
}

impl Person {
    fn code_at(&self, now_ms: u64) -> String {
        Totp::with_defaults(self.secret.to_vec()).unwrap().generate(now_ms / 1000)
    }

    fn enroll(&self, endpoint: &ServerEndpoint, clock: &AtomicU64) -> Arc<dyn ResolvesClientCert> {
        let key = KeyPair::generate().unwrap();
        let csr = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap();
        let spki = key.subject_public_key_info();
        let request = EnrollmentRequest { device_name: "Device", csr: csr.der().as_ref(), password: PASSWORD, expected_spki: &spki };
        let chain = endpoint
            .open_bootstrap(&self.invitation, WAIT)
            .unwrap()
            .enroll(request, |_, _| FirstTotpCode::parse(self.code_at(clock_now(clock))))
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(endpoint.root_der().to_vec())).unwrap();
        let identity = (vec![chain.leaf, chain.issuer], PrivatePkcs8KeyDer::from(key.serialize_der()).into());
        client_config(roots, Some(identity)).unwrap().client_auth_cert_resolver.clone()
    }
}

/// Three enrolled people (Alice, Bob, Cy), none of them in a room.
struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
    people: [Person; 3],
    devices: Vec<Arc<dyn ResolvesClientCert>>,
}

impl Fixture {
    fn new(features: u32) -> (Self, Running) {
        let directory = Scratch::new();
        let setup_time = wall_ms();
        let mut state = LabInstallation::initialize(&directory.0.join("server"), setup_time).unwrap();
        let fingerprint = state.issuer.root_fingerprint();
        let root_der = state.issuer.root_certificate().to_vec();
        let people = [
            Person { email: ALICE, secret: [17; 20], invitation: EnrollmentCode::from_bytes([1; 20]) },
            Person { email: BOB, secret: [19; 20], invitation: EnrollmentCode::from_bytes([2; 20]) },
            Person { email: CY, secret: [23; 20], invitation: EnrollmentCode::from_bytes([3; 20]) },
        ];
        let never = EnrollmentCode::from_bytes([4; 20]);
        let invited = people.iter().map(|person| (person.email, &person.invitation)).chain([(DEE, &never)]);
        for (email, invitation) in invited {
            let invite = Invite { email: email.into(), bootstrap_pub: invitation.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
            state.accounts.issue_invite(invite, setup_time).unwrap();
        }
        let first = start(state, setup_time, features, people.iter().map(|person| person.secret).collect());
        let mut fixture = Self { directory, fingerprint, root_der, people, devices: Vec::new() };
        let endpoint = fixture.endpoint(&first);
        for index in 0..3 {
            let device = fixture.people[index].enroll(&endpoint, &first.clock);
            fixture.devices.push(device);
        }
        first.stop();
        let running = start(fixture.reopen(), wall_ms().saturating_add(STEP_MS), features, Vec::new());
        (fixture, running)
    }

    fn endpoint(&self, running: &Running) -> ServerEndpoint {
        ServerEndpoint::new(&running.address.to_string(), "localhost", RootFingerprint::from_der(&self.root_der), &self.root_der).unwrap()
    }

    fn credentials(&self, running: &Running, person: usize) -> Credentials {
        running.advance(STEP_MS);
        let code = self.people[person].code_at(clock_now(&running.clock));
        Credentials::new(self.people[person].email, PASSWORD, &code).unwrap()
    }

    fn sign_in(&self, running: &Running, person: usize) -> SignedInSession {
        self.endpoint(running).sign_in(self.devices[person].clone(), &self.credentials(running, person)).unwrap()
    }

    /// The app's connection for `person`, signed in.
    fn app(&self, running: &Running, person: usize, poll_interval: Duration) -> (Worker, Receiver<Event>) {
        let config = WorkerConfig { poll_interval, first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
        let (worker, events) = Worker::start(self.endpoint(running), self.devices[person].clone(), config, || {}).unwrap();
        assert!(worker.sign_in(self.credentials(running, person)));
        (worker, events)
    }

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

/// What `want` finds in the first event it finds something in.
#[track_caller]
fn next<T>(events: &Receiver<Event>, phase: &str, want: impl Fn(Event) -> Option<T>) -> T {
    let end = Instant::now() + WAIT;
    loop {
        let left = end.checked_duration_since(Instant::now());
        let event = left.and_then(|left| events.recv_timeout(left).ok());
        assert!(event.is_some(), "no {phase} in time");
        if let Some(found) = event.and_then(&want) {
            return found;
        }
    }
}

/// Fast enough that a test does not wait for it.
const POLL: Duration = Duration::from_millis(50);
const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_FILES | FEATURE_READ_STATE | FEATURE_MORE;

/// What the command says about it and whether it succeeded.
fn command(args: &[&str]) -> (bool, String) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_crewcraft-server")).args(args).output().unwrap();
    (output.status.success(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
}

fn path(path: &std::path::Path) -> &str {
    path.to_str().unwrap()
}

impl Fixture {
    fn data(&self) -> PathBuf {
        self.directory.0.join("server")
    }

    /// `first-run` leaves these too; the fixture makes only the stores.
    fn settings(&self) {
        fs::write(self.data().join("trust-root.der"), &self.root_der).unwrap();
        let config = ServerConfig { name: ServerName::parse("chat.example.org").unwrap(), listen: "127.0.0.1:7443".parse().unwrap() };
        fs::write(self.data().join("server.conf"), config.encode()).unwrap();
        #[cfg(unix)]
        fs::set_permissions(self.data().join("server.conf"), std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    }
}

fn signed_in(events: &Receiver<Event>) {
    next(events, "being signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
}

/// Wait until the app shows a message that says `text`.
#[track_caller]
fn shows(events: &Receiver<Event>, text: &str) -> Vec<Shown> {
    next(events, text, |event| {
        let Event::Room { shown, .. } = event else { return None };
        shown.iter().any(|shown| matches!(shown, Shown::Line(line) if line.html == text)).then_some(shown.clone())
    })
}

/// Every message of `room` that says something, as `session` reads it.
fn said(session: &mut SignedInSession, room: &str) -> Vec<String> {
    session.list_rooms().unwrap();
    let shown = session.sync(room).unwrap().1;
    shown.into_iter().filter_map(|shown| if let Shown::Line(line) = shown { Some(line.html) } else { None }).collect()
}

/// Everything in `folder`, by its path in it.
fn everything(folder: &std::path::Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(next) = folders.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                // The lock is held on Windows, and says nothing.
                let bytes = if path.ends_with("state.lock") { Vec::new() } else { fs::read(&path).unwrap() };
                found.insert(path.strip_prefix(folder).unwrap().to_owned(), bytes);
            }
        }
    }
    found
}

#[test]
fn a_backup_of_a_running_server_serves_what_was_there() {
    let (fixture, running) = Fixture::new(OFFERED);
    fixture.settings();
    let token = b"a setting of the operator's own";
    fs::write(fixture.data().join("something.toml"), token).unwrap();
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let sent = alice.upload_bytes(&room, "plan.txt", b"the whole plan").unwrap();
    alice.post_files(&room, "before", vec![sent.file]).unwrap();
    // Bob's app will have read further than the backup goes, and stays open while the server is put back.
    let (app, sees) = fixture.app(&running, 1, POLL);
    signed_in(&sees);
    assert!(app.send(Command::Sync { room: room.clone() }));
    shows(&sees, "before");
    // Somebody is in the middle of sending a file.
    fs::write(fixture.data().join("files").join("partial").join("ab"), "half").unwrap();
    let before = everything(&fixture.data());

    let backup = fixture.directory.0.join("backup");
    let (ok, told) = command(&["backup", path(&fixture.data()), path(&backup)]);
    assert!(ok && told.contains("1 rooms, 1 uploaded files"), "{told}");
    assert_eq!(everything(&fixture.data()), before, "the server's own data is only read");
    assert_eq!(fs::read(backup.join("something.toml")).unwrap(), token);
    assert!(!backup.join("files").join("partial").join("ab").exists());
    #[cfg(unix)]
    for private in [backup.clone(), backup.join("service.key"), backup.join("something.toml")] {
        let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&private).unwrap().permissions());
        assert_eq!(mode & 0o077, 0, "{}", private.display());
    }

    alice.post(&room, "after").unwrap();
    drop(alice);
    let address = running.address.to_string();
    shows(&sees, "after");
    running.stop();

    let restored = fixture.directory.0.join("restored");
    let (ok, told) = command(&["restore", path(&backup), path(&restored)]);
    assert!(ok, "{told}");
    let state = LabInstallation::open(&restored, fixture.fingerprint, wall_ms()).unwrap();
    let running = start_at(&address, state, wall_ms().saturating_add(10 * STEP_MS), OFFERED, Vec::new());
    let mut alice = fixture.sign_in(&running, 0);
    assert_eq!(said(&mut alice, &room), ["before"]);
    assert_eq!(alice.download_bytes(sent.file, sent.size, 100).unwrap(), b"the whole plan");
    alice.post(&room, "again").unwrap();
    let shown = shows(&sees, "again");
    assert!(!shown.iter().any(|shown| matches!(shown, Shown::Line(line) if line.html == "after")), "{shown:?}");
    drop(alice);
    running.stop();
}

/// A server that stopped, with one room, one message and one file.
fn stopped() -> (Fixture, PathBuf) {
    let (fixture, running) = Fixture::new(OFFERED);
    fixture.settings();
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[]).unwrap();
    let sent = alice.upload_bytes(&room, "plan.txt", b"the whole plan").unwrap();
    alice.post_files(&room, "said", vec![sent.file]).unwrap();
    drop(alice);
    running.stop();
    let backup = fixture.directory.0.join("backup");
    (fixture, backup)
}

/// The names beside the server's data.
fn beside(fixture: &Fixture) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(&fixture.directory.0).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

#[test]
fn an_unfinished_last_record_is_left_out_and_a_damaged_one_stops_it() {
    let (fixture, backup) = stopped();
    let rooms = fixture.data().join("rooms.journal");
    let whole = fs::read(&rooms).unwrap();
    // A record that says it is 40 bytes long, of which 3 arrived.
    fs::write(&rooms, [&whole[..], &[0, 0, 0, 40, 1, 2, 3]].concat()).unwrap();
    let (ok, told) = command(&["backup", path(&fixture.data()), path(&backup)]);
    assert!(ok && told.contains("the last 7 bytes of rooms.journal"), "{told}");
    assert_eq!(fs::read(backup.join("rooms.journal")).unwrap(), whole);

    let again = fixture.directory.0.join("again");
    let accounts = fixture.data().join("accounts.journal");
    let good = fs::read(&accounts).unwrap();
    // In the words of the second record, and in the length of the first: no record is that long.
    let second = 4 + u32::from_be_bytes([good[0], good[1], good[2], good[3]]) as usize + 32;
    for (at, value) in [(second + 6, good[second + 6] ^ 1), (0, 9)] {
        let mut bad = good.clone();
        bad[at] = value;
        fs::write(&accounts, &bad).unwrap();
        let (ok, told) = command(&["backup", path(&fixture.data()), path(&again)]);
        assert!(!ok && told.contains("accounts.journal is damaged at byte"), "{told}");
        assert_eq!(fs::read(&accounts).unwrap(), bad, "nothing was cut off");
    }
    // Damage that no journal shows: the server's key.
    fs::write(&accounts, &good).unwrap();
    fs::write(fixture.data().join("issuer.state"), "not it").unwrap();
    let (ok, told) = command(&["backup", path(&fixture.data()), path(&again)]);
    assert!(!ok && told.contains("does not open"), "{told}");
    assert_eq!(beside(&fixture), ["backup", "server"]);
}

#[test]
fn a_damaged_file_is_named_and_the_rest_is_kept() {
    let (fixture, backup) = stopped();
    let files = fixture.data().join("files");
    let stored = everything(&files);
    let stored = files.join(stored.keys().next().unwrap());
    fs::write(&stored, "something else").unwrap();
    let (ok, told) = command(&["backup", path(&fixture.data()), path(&backup)]);
    let name = stored.file_name().unwrap().to_str().unwrap();
    assert!(!ok && told.contains(name), "{told}");
    assert!(LabInstallation::open(&backup, fixture.fingerprint, wall_ms()).is_ok());
    fs::remove_file(&stored).unwrap();
    let (ok, told) = command(&["backup", path(&fixture.data()), path(&fixture.directory.0.join("again"))]);
    assert!(!ok && told.contains(name), "{told}");
}

#[test]
fn it_never_writes_over_anything() {
    let (fixture, backup) = stopped();
    let data = fixture.data();
    fs::create_dir(&backup).unwrap();
    let refused = |from: &std::path::Path, to: &std::path::Path, why: &str| {
        let (ok, told) = command(&["backup", path(from), path(to)]);
        assert!(!ok && told.contains(why), "{told}");
    };
    refused(&data, &backup, "exists already");
    refused(&data, &data, "exists already");
    refused(&data, &data.join("files").join("backup"), "cannot be inside");
    refused(&backup, &fixture.directory.0.join("again"), "no server's data");
    // What an interrupted copy left is not a backup, and is not built on either.
    fs::create_dir(fixture.directory.0.join("again.part")).unwrap();
    refused(&data, &fixture.directory.0.join("again"), "interrupted");
    assert_eq!(beside(&fixture), ["again.part", "backup", "server"]);
    assert_eq!(fs::read_dir(&backup).unwrap().count(), 0);
}
