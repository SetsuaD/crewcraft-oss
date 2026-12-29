//! T527: messages and calls go on while files are on their way, and a file goes on after the connection was lost. Real
//! parts: the network server with its journal and file store, a person enrolled through the bootstrap with TOTP
//! confirmation, and the app's connection worker. Between them is a relay that passes on only so many bytes a second and
//! cuts connections. Synthetic fixture provenance: CrewCraft's own T526 fixture. A file has to take some seconds here:
//! what happens meanwhile is the subject (testing standard F5).
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::Credentials;
use crewcraft::worker::{Event, Problem, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_READ_STATE};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const WAIT: Duration = Duration::from_secs(10);
/// What the server allows, as `crewcraft-server serve` does.
const PATIENT: Duration = Duration::from_secs(120);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic files between password";
const ALICE: &str = "alice@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn clock_now(clock: &AtomicU64) -> u64 {
    wall_ms().max(clock.load(Ordering::SeqCst))
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!("crewcraft-t527-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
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
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn start(state: LabInstallation, now_ms: u64, secrets: Vec<[u8; 20]>) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: PATIENT, signed_in_frame: PATIENT, bootstrap: WAIT },
        protocol: ServerSide {
            min_version: 1,
            max_version: 1,
            features: FEATURE_LIST_ROOMS | FEATURE_FILES | FEATURE_CALLS | FEATURE_READ_STATE,
            name: "files between test".into(),
        },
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

/// Alice, enrolled, in a room.
struct Fixture {
    root_der: Vec<u8>,
    alice: Person,
    device: Arc<dyn ResolvesClientCert>,
    running: Running,
    room: String,
    directory: Scratch,
}

impl Fixture {
    fn new() -> Self {
        let directory = Scratch::new();
        let setup_time = wall_ms();
        let mut state = LabInstallation::initialize(&directory.0.join("server"), setup_time).unwrap();
        let root_der = state.issuer.root_certificate().to_vec();
        let alice = Person { secret: [17; 20], invitation: EnrollmentCode::from_bytes([1; 20]) };
        let bootstrap_pub = alice.invitation.bootstrap_public_key();
        state.accounts.issue_invite(Invite { email: ALICE.into(), bootstrap_pub, expires_ms: setup_time + 600_000 }, setup_time).unwrap();
        let room = state.rooms.create_room(ALICE, "Project").unwrap();
        let running = start(state, setup_time, vec![alice.secret]);
        let device = alice.enroll(&endpoint(&root_der, running.address), &running.clock);
        Self { root_der, alice, device, running, room, directory }
    }

    /// The app's connection, signed in through `relay`.
    fn app(&self, relay: &Relay, poll_interval: Duration) -> (Worker, Receiver<Event>) {
        self.running.advance(STEP_MS);
        let code = self.alice.code_at(clock_now(&self.running.clock));
        let quick = Duration::from_millis(50);
        let config = WorkerConfig { poll_interval, first_retry: quick, max_retry: quick };
        let (worker, events) = Worker::start(endpoint(&self.root_der, relay.address), self.device.clone(), config, || {}).unwrap();
        assert!(worker.sign_in(Credentials::new(ALICE, PASSWORD, &code).unwrap()));
        (worker, events)
    }
}

fn endpoint(root_der: &[u8], address: SocketAddr) -> ServerEndpoint {
    ServerEndpoint::new(&address.to_string(), "localhost", RootFingerprint::from_der(root_der), root_der).unwrap()
}

/// How often the app asks for news.
const OFTEN: Duration = Duration::from_millis(50);
/// What passes in a second, each way.
const RATE: usize = 256 * 1024;

/// Passes connections on to a server, slowly.
struct Relay {
    address: SocketAddr,
    connections: Arc<Mutex<Vec<TcpStream>>>,
    /// How many bytes it has passed on.
    passed: Arc<AtomicUsize>,
}

impl Relay {
    /// Each piece takes `delay` longer.
    fn new(server: SocketAddr, delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let connections = Arc::new(Mutex::new(Vec::new()));
        let passed = Arc::new(AtomicUsize::new(0));
        let (open, count) = (connections.clone(), passed.clone());
        thread::spawn(move || {
            for app in listener.incoming() {
                let (Ok(app), Ok(upstream)) = (app, TcpStream::connect(server)) else { return };
                let (Ok(from_app), Ok(to_server), Ok(kept)) = (app.try_clone(), upstream.try_clone(), app.try_clone()) else { return };
                open.lock().unwrap().push(kept);
                let (up, down) = (count.clone(), count.clone());
                thread::spawn(move || pass(from_app, to_server, delay, &up));
                thread::spawn(move || pass(upstream, app, delay, &down));
            }
        });
        Self { address, connections, passed }
    }

    /// Wait until a good part of a file has passed.
    fn is_busy(&self) {
        let before = self.passed.load(Ordering::SeqCst);
        let end = Instant::now() + WAIT;
        while self.passed.load(Ordering::SeqCst) < before + RATE {
            assert!(Instant::now() < end, "nothing moves");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Break every connection. New ones are taken.
    fn cut(&self) {
        for connection in self.connections.lock().unwrap().drain(..) {
            let _ = connection.shutdown(Shutdown::Both);
        }
    }
}

fn pass(mut from: TcpStream, mut to: TcpStream, delay: Duration, passed: &AtomicUsize) {
    let mut bytes = [0u8; 8 * 1024];
    while let Ok(read) = from.read(&mut bytes) {
        thread::sleep(delay + Duration::from_secs_f64(read as f64 / RATE as f64));
        if read == 0 || to.write_all(&bytes[..read]).is_err() {
            break;
        }
        passed.fetch_add(read, Ordering::SeqCst);
    }
    let _ = to.shutdown(Shutdown::Both);
}

/// The next event `wanted` picks. A transfer that failed is a failure of the test, unless the connection was cut.
#[track_caller]
fn next<T>(events: &Receiver<Event>, wanted: impl Fn(&Event) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let event = events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap();
        if let Some(found) = wanted(&event) {
            return found;
        }
        assert!(!matches!(event, Event::Failed(Problem::LocalFile(_) | Problem::Refused(_)) | Event::Disconnected), "{event:?}");
    }
}

fn signed_in(event: &Event) -> Option<()> {
    matches!(event, Event::SignedIn { .. }).then_some(())
}

fn uploaded(event: &Event) -> Option<([u8; 16], String, u64)> {
    if let Event::Uploaded { file, name, size, .. } = event { Some((*file, name.clone(), *size)) } else { None }
}

fn saved(event: &Event) -> Option<PathBuf> {
    if let Event::Saved { path, .. } = event { Some(path.clone()) } else { None }
}

/// Whether the message sent arrived before any upload ended.
fn posted_first(event: &Event) -> Option<bool> {
    match event {
        Event::Posted { .. } => Some(true),
        Event::Uploaded { .. } => Some(false),
        _ => None,
    }
}

impl Fixture {
    /// A file of `size` bytes, called `name`.
    fn file(&self, name: &str, size: usize) -> (PathBuf, Vec<u8>) {
        let content: Vec<u8> = (0..size).map(|n| (n % 251) as u8).collect();
        let path = self.directory.0.join(name);
        fs::write(&path, &content).unwrap();
        (path, content)
    }

    fn attach(&self, app: &Worker, path: &Path) {
        assert!(app.send(Command::Attach { room: self.room.clone(), path: path.to_owned() }));
    }

    fn post(&self, app: &Worker) {
        assert!(app.send(Command::Post { room: self.room.clone(), text: "meanwhile".into() }));
    }

    fn save(&self, app: &Worker, (file, size): ([u8; 16], u64), name: &str) -> PathBuf {
        let to = self.directory.0.join(name);
        assert!(app.send(Command::Save { file, size, name: name.into(), to: Some(to.clone()) }));
        to
    }
}

#[test]
fn messages_and_small_pictures_go_on_while_a_file_is_on_its_way() {
    let fixture = Fixture::new();
    let relay = Relay::new(fixture.running.address, Duration::ZERO);
    let (app, events) = fixture.app(&relay, OFTEN);
    next(&events, signed_in);
    let (small, picture) = fixture.file("small.bin", 2_000);
    fixture.attach(&app, &small);
    let (small, ..) = next(&events, uploaded);

    let (large, content) = fixture.file("large.bin", 3 * RATE);
    fixture.attach(&app, &large);
    let (last, _) = fixture.file("last.bin", 10);
    fixture.attach(&app, &last);
    fixture.post(&app);
    assert!(next(&events, posted_first), "the message waited for the file");
    assert!(app.send(Command::Preview { file: small, size: 2_000 }));
    let shown = next(&events, |event| match event {
        Event::Preview { bytes, .. } => Some(Some(bytes.clone())),
        Event::Uploaded { .. } => Some(None),
        _ => None,
    });
    assert!(shown == Some(picture), "the picture waited for the file, or is another one");

    let (file, name, size) = next(&events, uploaded);
    assert_eq!(name, "large.bin", "files stay in their order");
    assert_eq!(next(&events, uploaded).1, "last.bin");
    let to = fixture.save(&app, (file, size), "back.bin");
    fixture.post(&app);
    assert!(next(&events, |event| match event {
        Event::Posted { .. } => Some(true),
        Event::Saved { .. } => Some(false),
        _ => None,
    }));
    assert_eq!(next(&events, saved), to);
    assert!(fs::read(&to).unwrap() == content, "the file came back changed");
}

#[test]
fn a_file_goes_on_after_the_connection_was_lost() {
    let fixture = Fixture::new();
    // It asks for no news meanwhile: the file is what finds the connection gone.
    let relay = Relay::new(fixture.running.address, Duration::ZERO);
    let (app, events) = fixture.app(&relay, Duration::from_secs(300));
    next(&events, signed_in);
    let (path, content) = fixture.file("large.bin", 3 * RATE);
    fixture.attach(&app, &path);
    relay.is_busy();
    relay.cut();
    next(&events, signed_in);
    let (file, _, size) = next(&events, uploaded);

    let to = fixture.save(&app, (file, size), "back.bin");
    relay.is_busy();
    assert!(to.exists(), "the file is under way");
    relay.cut();
    next(&events, signed_in);
    assert_eq!(next(&events, saved), to);
    assert!(fs::read(&to).unwrap() == content, "the file came back changed");
}

#[test]
fn a_file_moves_during_a_call_however_slow_the_connection_is() {
    let fixture = Fixture::new();
    // Asking how the call is takes longer than the time until the app asks again.
    let relay = Relay::new(fixture.running.address, OFTEN);
    let (app, events) = fixture.app(&relay, OFTEN);
    next(&events, signed_in);
    assert!(app.send(Command::CallStart { room: fixture.room.clone(), video: false }));
    next(&events, |event| matches!(event, Event::InCall { .. }).then_some(()));
    let (path, _) = fixture.file("large.bin", RATE / 4);
    fixture.attach(&app, &path);
    assert_eq!(next(&events, uploaded).1, "large.bin");
}

#[test]
fn signing_out_gives_up_what_was_on_its_way() {
    let fixture = Fixture::new();
    let relay = Relay::new(fixture.running.address, Duration::ZERO);
    let (app, events) = fixture.app(&relay, OFTEN);
    next(&events, signed_in);
    let (path, _) = fixture.file("large.bin", 3 * RATE);
    fixture.attach(&app, &path);
    let (file, _, size) = next(&events, uploaded);
    let to = fixture.save(&app, (file, size), "back.bin");
    let (copy, _) = fixture.file("copy.bin", 3 * RATE);
    assert!(app.attach_copy(fixture.room.clone(), copy.clone()));
    relay.is_busy();
    assert!(to.exists() && copy.exists(), "both are under way");
    assert!(app.sign_out());
    next(&events, |event| matches!(event, Event::SignedOut).then_some(()));
    assert!(!to.exists(), "half a file is left");
    assert!(!copy.exists(), "the copy made for the upload is left");
}
