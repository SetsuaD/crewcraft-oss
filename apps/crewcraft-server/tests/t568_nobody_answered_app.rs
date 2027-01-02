//! T568 end to end: what the worker tells of a call that nobody answered makes the window offer a voice message, and the
//! command line says so too. The window's part alone is `crates/desktop-ui/tests/t568_nobody_answered.rs`.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::app::worker_update;
use crewcraft::call_command;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::Credentials;
use crewcraft::worker::{Event, Installed, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_desktop_ui::Window;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MORE, FEATURE_READ_STATE};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t567-{}-{nonce}", std::process::id()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "meetings test".into() },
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

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_MORE | FEATURE_READ_STATE | FEATURE_DIRECT | FEATURE_CALLS;

/// A person's app: the worker, and a window that hears what it tells.
struct App {
    worker: Worker,
    events: mpsc::Receiver<Event>,
    window: Window,
}

impl App {
    fn new(fixture: &Fixture, running: &Running, person: usize) -> Self {
        let device = fixture.devices[person].clone();
        let config = WorkerConfig { poll_interval: Duration::from_millis(100), ..WorkerConfig::default() };
        let (worker, events) = Worker::start_installed(fixture.endpoint(running), device, config, Installed::kept_nowhere(), || {}).unwrap();
        assert!(worker.sign_in(fixture.credentials(running, person)));
        let mut window = Window::new();
        window.offer_voice();
        Self { worker, events, window }
    }

    /// Tell the window everything until `found` finds what it looks for.
    fn until<T>(&mut self, what: &str, found: impl Fn(&Event) -> Option<T>) -> T {
        let end = Instant::now() + WAIT;
        loop {
            let Ok(event) = self.events.recv_timeout(end.saturating_duration_since(Instant::now())) else { panic!("never: {what}") };
            let wanted = found(&event);
            for update in worker_update(event) {
                self.window.apply(update);
            }
            if let Some(wanted) = wanted {
                return wanted;
            }
        }
    }

    fn call(&mut self, room: &str) -> u64 {
        assert!(self.worker.send(Command::CallStart { room: room.to_owned(), video: false }));
        self.until("the call", |event| if let Event::InCall { call, .. } = event { Some(*call) } else { None })
    }

    /// Leave the call, and wait until this app knows that it is over too.
    fn leave(&mut self, room: &str, call: u64) {
        assert!(self.worker.send(Command::CallLeave { room: room.to_owned(), call }));
        let (mut left, mut over) = (false, false);
        while !(left && over) {
            let told = |event: &Event| match event {
                Event::LeftCall { .. } => Some((true, false)),
                Event::Calls { room: at, open: None, .. } if at == room => Some((false, true)),
                _ => None,
            };
            let (now_left, now_over) = self.until("the end of the call", told);
            (left, over) = (left || now_left, over || now_over);
        }
    }

    fn offers(&self) -> bool {
        self.window.announcement().is_some_and(|said| said.contains("did not answer"))
    }
}

#[test]
fn the_caller_hears_that_nobody_answered() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = App::new(&fixture, &running, 0);
    alice.until("Alice is signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert!(alice.worker.send(Command::OpenDirect { person: BOB.to_owned() }));
    let room = alice.until("the conversation", |event| if let Event::DirectOpened { room } = event { Some(room.clone()) } else { None });

    let call = alice.call(&room);
    alice.leave(&room, call);
    assert!(alice.offers(), "{:?}", alice.window.announcement());

    // The next time Bob is there.
    let mut bob = App::new(&fixture, &running, 1);
    let call = alice.call(&room);
    let rings = |event: &Event| matches!(event, Event::Calls { open: Some(open), .. } if open.call == call).then_some(());
    bob.until("Bob sees the call", rings);
    assert!(bob.worker.send(Command::CallJoin { room: room.clone(), call }));
    bob.until("Bob is in it", |event| matches!(event, Event::InCall { .. }).then_some(()));
    alice.until("Alice sees him", |event| matches!(event, Event::Calls { open: Some(open), .. } if open.participants.len() == 2).then_some(()));
    bob.worker.send(Command::CallLeave { room: room.clone(), call });
    alice.until("he left", |event| matches!(event, Event::Calls { open: Some(open), .. } if open.participants.len() == 1).then_some(()));
    alice.leave(&room, call);
    assert!(!alice.offers());
    drop(alice);

    // From the command line, alone and with Bob.
    for answers in [false, true] {
        let device = fixture.devices[0].clone();
        let started = Worker::start_installed(fixture.endpoint(&running), device, WorkerConfig::default(), Installed::kept_nowhere(), || {}).unwrap();
        let (type_line, lines) = mpsc::channel();
        let said = Arc::new(Mutex::new(Vec::new()));
        let (log, credentials, at) = (said.clone(), fixture.credentials(&running, 0), room.clone());
        let command =
            thread::spawn(move || call_command::run(&started, credentials, &at, &lines, &mut |line| log.lock().unwrap().push(line.to_owned())));
        if answers {
            let call = bob.until("the next call", |event| if let Event::Ring { call, .. } = event { Some(*call) } else { None });
            assert!(bob.worker.send(Command::CallJoin { room: room.clone(), call }));
            let end = Instant::now() + WAIT;
            while !said.lock().unwrap().iter().any(|line: &String| line.contains(BOB)) {
                assert!(Instant::now() < end, "{:?}", said.lock().unwrap());
                type_line.send("who".to_owned()).unwrap();
                thread::sleep(Duration::from_millis(100));
            }
        }
        type_line.send("leave".to_owned()).unwrap();
        command.join().unwrap().unwrap();
        let alone = said.lock().unwrap().iter().any(|line| line.starts_with("Nobody else was in the call."));
        assert_eq!(alone, !answers, "{:?}", said.lock().unwrap());
        if !answers {
            bob.until("its end", |event| matches!(event, Event::Calls { open: None, .. }).then_some(()));
        }
    }
    drop(bob);
    running.stop();
}
