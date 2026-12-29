//! T526: a person stays signed in when the connection breaks while the app is coming back. Real parts: the network server
//! with its journal, a person enrolled through the bootstrap with TOTP confirmation, and the app's connection worker.
//! Between them is a relay that cuts connections, or lets nothing through after the encryption is set up.
//! Synthetic fixture provenance: CrewCraft's own T525 fixture. The wait for a silent connection is the subject, so one case
//! takes some seconds (testing standard F5).
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::Credentials;
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::FEATURE_LIST_ROOMS;
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const WAIT: Duration = Duration::from_secs(10);
/// What the server allows, as `crewcraft-server serve` does.
const PATIENT: Duration = Duration::from_secs(120);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic broken resume password";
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
        let path = std::env::temp_dir().join(format!("crewcraft-t526-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features: FEATURE_LIST_ROOMS, name: "broken resume test".into() },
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
    _directory: Scratch,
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
        state.rooms.create_room(ALICE, "Project").unwrap();
        let running = start(state, setup_time, vec![alice.secret]);
        let device = alice.enroll(&endpoint(&root_der, running.address), &running.clock);
        Self { root_der, alice, device, running, _directory: directory }
    }

    /// The app's connection, signed in through `relay`.
    fn app(&self, relay: &Relay) -> (Worker, Receiver<Event>) {
        self.running.advance(STEP_MS);
        let code = self.alice.code_at(clock_now(&self.running.clock));
        let quick = Duration::from_millis(50);
        let config = WorkerConfig { poll_interval: quick, first_retry: quick, max_retry: quick };
        let (worker, events) = Worker::start(endpoint(&self.root_der, relay.address), self.device.clone(), config, || {}).unwrap();
        assert!(worker.sign_in(Credentials::new(ALICE, PASSWORD, &code).unwrap()));
        (worker, events)
    }
}

fn endpoint(root_der: &[u8], address: SocketAddr) -> ServerEndpoint {
    ServerEndpoint::new(&address.to_string(), "localhost", RootFingerprint::from_der(root_der), root_der).unwrap()
}

/// What happens to a connection.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    Open,
    /// The encryption is set up; then it is closed.
    Closed,
    /// The encryption is set up; then nothing comes from the server any more.
    Silent,
}

/// Passes connections on to a server: the next ones as `next` says, from its end, and then open.
struct Relay {
    address: SocketAddr,
    next: Arc<Mutex<Vec<Way>>>,
    connections: Arc<Mutex<Vec<TcpStream>>>,
    /// How many were not left open.
    spoiled: Arc<AtomicUsize>,
}

impl Relay {
    fn new(server: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (next, connections) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
        let spoiled = Arc::new(AtomicUsize::new(0));
        let (ways, open, count) = (next.clone(), connections.clone(), spoiled.clone());
        thread::spawn(move || {
            for app in listener.incoming() {
                let (Ok(app), Ok(upstream)) = (app, TcpStream::connect(server)) else { return };
                let (Ok(from_app), Ok(to_server), Ok(kept)) = (app.try_clone(), upstream.try_clone(), app.try_clone()) else { return };
                open.lock().unwrap().push(kept);
                let way = ways.lock().unwrap().pop().unwrap_or(Way::Open);
                if way != Way::Open {
                    count.fetch_add(1, Ordering::SeqCst);
                }
                thread::spawn(move || pass(from_app, to_server, Way::Open));
                thread::spawn(move || pass(upstream, app, way));
            }
        });
        Self { address, next, connections, spoiled }
    }

    /// Break every connection, and treat the next ones as `ways` says.
    fn cut(&self, ways: &[Way]) {
        self.next.lock().unwrap().extend(ways.iter().rev());
        for connection in self.connections.lock().unwrap().drain(..) {
            let _ = connection.shutdown(Shutdown::Both);
        }
    }
}

fn pass(mut from: TcpStream, mut to: TcpStream, way: Way) {
    let mut bytes = [0u8; 16 * 1024];
    let mut pieces = 0;
    while let Ok(read) = from.read(&mut bytes) {
        pieces += 1;
        // The server's first piece is its part of the encryption.
        match way {
            Way::Closed if pieces > 1 => break,
            Way::Silent if pieces > 1 && read > 0 => continue,
            _ => {}
        }
        if read == 0 || to.write_all(&bytes[..read]).is_err() {
            break;
        }
    }
    let _ = to.shutdown(Shutdown::Both);
}

/// What the app says until it is signed in: whether it had to ask for the sign-in again.
#[track_caller]
fn signed_in_again(events: &Receiver<Event>) -> bool {
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        match events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap() {
            Event::SignedIn { .. } => return false,
            Event::SessionEnded | Event::Disconnected => return true,
            _ => {}
        }
    }
}

#[test]
fn a_connection_that_breaks_while_the_app_comes_back_does_not_sign_the_person_out() {
    let fixture = Fixture::new();
    let relay = Relay::new(fixture.running.address);
    let (_app, events) = fixture.app(&relay);
    assert!(!signed_in_again(&events));
    // More often in all than a server that cannot reopen sessions is asked, but never in a row.
    for round in 1..=2 {
        relay.cut(&[Way::Closed, Way::Closed]);
        assert!(!signed_in_again(&events), "round {round}");
    }
    assert_eq!(relay.spoiled.load(Ordering::SeqCst), 4, "every broken connection was tried");
}

#[test]
fn a_connection_that_goes_silent_while_the_app_comes_back_does_not_sign_the_person_out() {
    let fixture = Fixture::new();
    let relay = Relay::new(fixture.running.address);
    let (_app, events) = fixture.app(&relay);
    assert!(!signed_in_again(&events));
    relay.cut(&[Way::Silent]);
    assert!(!signed_in_again(&events));
    assert_eq!(relay.spoiled.load(Ordering::SeqCst), 1);
}

#[test]
fn a_server_that_never_reopens_the_session_ends_it() {
    let fixture = Fixture::new();
    let relay = Relay::new(fixture.running.address);
    let (_app, events) = fixture.app(&relay);
    assert!(!signed_in_again(&events));
    relay.cut(&[Way::Closed; 20]);
    assert!(signed_in_again(&events));
}
