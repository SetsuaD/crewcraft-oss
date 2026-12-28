//! T525: a slow connection and a slow answer are not a lost connection. A file part, a busy room and a sign-in each take
//! longer here than one answer may usually take, and still arrive. Real parts: the network server with its journal, a
//! person enrolled through the bootstrap with TOTP confirmation, and the app's signed-in session. Between them is a relay
//! that passes on only so many bytes a second.
//! Synthetic fixture provenance: CrewCraft's own T354 fixture. The waits are the subject, so each case takes some seconds
//! (testing standard F5).
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_FILES, FEATURE_LIST_ROOMS, MAX_CHUNK};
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
const PASSWORD: &str = "synthetic slow link password";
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
        let path = std::env::temp_dir().join(format!("crewcraft-t525-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features: FEATURE_LIST_ROOMS | FEATURE_FILES, name: "slow link test".into() },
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

/// Alice, enrolled, in a room with `posts` long messages.
struct Fixture {
    root_der: Vec<u8>,
    alice: Person,
    room: String,
    device: Arc<dyn ResolvesClientCert>,
    running: Running,
    directory: Scratch,
}

impl Fixture {
    fn new(posts: usize) -> Self {
        let directory = Scratch::new();
        let setup_time = wall_ms();
        let mut state = LabInstallation::initialize(&directory.0.join("server"), setup_time).unwrap();
        let root_der = state.issuer.root_certificate().to_vec();
        let alice = Person { secret: [17; 20], invitation: EnrollmentCode::from_bytes([1; 20]) };
        let bootstrap_pub = alice.invitation.bootstrap_public_key();
        state.accounts.issue_invite(Invite { email: ALICE.into(), bootstrap_pub, expires_ms: setup_time + 600_000 }, setup_time).unwrap();
        let room = state.rooms.create_room(ALICE, "Project").unwrap();
        for seconds_ago in (0..posts as u64).rev() {
            // Not all at once: a person may only write so fast.
            state.rooms.post(&room, ALICE, &"x".repeat(POST_CHARS), setup_time - seconds_ago * 1_000).unwrap();
        }
        let running = start(state, setup_time, vec![alice.secret]);
        let device = alice.enroll(&endpoint(&root_der, running.address), &running.clock);
        Self { root_der, alice, room, device, running, directory }
    }

    /// Sign in through `relay`.
    fn sign_in(&self, relay: SocketAddr) -> SignedInSession {
        self.running.advance(STEP_MS);
        let code = self.alice.code_at(clock_now(&self.running.clock));
        let credentials = Credentials::new(ALICE, PASSWORD, &code).unwrap();
        endpoint(&self.root_der, relay).sign_in(self.device.clone(), &credentials).unwrap()
    }
}

fn endpoint(root_der: &[u8], address: SocketAddr) -> ServerEndpoint {
    ServerEndpoint::new(&address.to_string(), "localhost", RootFingerprint::from_der(root_der), root_der).unwrap()
}

const POST_CHARS: usize = 3_500;
/// Longer than the app once waited for any one answer.
const LONG: Duration = Duration::from_secs(4);

/// How a relay passes on what comes from one side.
#[derive(Clone, Copy)]
enum Pace {
    /// So many bytes a second.
    BytesPerSecond(usize),
    /// The first piece at once, the second after `LONG`, the rest at once.
    SecondPieceLate,
}

/// Passes connections on to `server`, both ways at `pace`.
fn relay(server: SocketAddr, pace: Pace) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        for app in listener.incoming() {
            let (Ok(app), Ok(upstream)) = (app, TcpStream::connect(server)) else { return };
            let (Ok(from_app), Ok(to_server)) = (app.try_clone(), upstream.try_clone()) else { return };
            thread::spawn(move || pass(from_app, to_server, if let Pace::SecondPieceLate = pace { Pace::BytesPerSecond(1 << 30) } else { pace }));
            thread::spawn(move || pass(upstream, app, pace));
        }
    });
    address
}

fn pass(mut from: TcpStream, mut to: TcpStream, pace: Pace) {
    let mut bytes = [0u8; 16 * 1024];
    let mut pieces = 0;
    while let Ok(read) = from.read(&mut bytes) {
        pieces += 1;
        match pace {
            Pace::BytesPerSecond(rate) => thread::sleep(Duration::from_secs_f64(read as f64 / rate as f64)),
            Pace::SecondPieceLate if pieces == 2 => thread::sleep(LONG),
            Pace::SecondPieceLate => {}
        }
        if read == 0 || to.write_all(&bytes[..read]).is_err() {
            break;
        }
    }
    let _ = to.shutdown(Shutdown::Both);
}

#[test]
fn a_file_goes_both_ways_over_a_slow_connection() {
    let fixture = Fixture::new(0);
    // A whole part takes `LONG` to pass.
    let slow = relay(fixture.running.address, Pace::BytesPerSecond(MAX_CHUNK / LONG.as_secs() as usize));
    let mut alice = fixture.sign_in(slow);
    let content: Vec<u8> = (0..MAX_CHUNK + 1_000).map(|n| (n % 251) as u8).collect();
    let (here, back) = (fixture.directory.0.join("plan.bin"), fixture.directory.0.join("back.bin"));
    fs::write(&here, &content).unwrap();
    let sent = alice.upload(&fixture.room, &here, &mut |_, _| {}).unwrap();
    alice.download_to(sent.file, sent.size, &back).unwrap();
    assert!(fs::read(&back).unwrap() == content, "the file came back changed");
    alice.post(&fixture.room, "still signed in").unwrap();
}

#[test]
fn a_busy_room_comes_in_full_over_a_slow_connection() {
    let posts = 220;
    let fixture = Fixture::new(posts);
    // The whole room takes longer than one operation usually may; no single message does.
    let slow = relay(fixture.running.address, Pace::BytesPerSecond(posts * POST_CHARS / 12));
    let mut alice = fixture.sign_in(slow);
    let (_, lines) = alice.sync(&fixture.room).unwrap();
    assert_eq!(lines.len(), posts);
}

#[test]
fn a_sign_in_the_server_takes_long_to_answer_goes_through() {
    let fixture = Fixture::new(0);
    let late = relay(fixture.running.address, Pace::SecondPieceLate);
    let mut alice = fixture.sign_in(late);
    alice.post(&fixture.room, "signed in").unwrap();
}
