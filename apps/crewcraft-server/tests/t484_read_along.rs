//! T484 end to end: what arrives in the open room, while the person looks at it, is read at once; what they are not looking
//! at stays unread until they are back, and what was marked unread on another device stays so.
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
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MORE, FEATURE_READ_STATE, FEATURE_ROOM_DETAILS};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t484-{}-{nonce}", std::process::id()));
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

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_ROOM_DETAILS | FEATURE_MORE;

const ROOM: &str = "plans";

/// Bob has the end of his open room in front of him, up to `through`; or not.
fn look(bob: &Worker, through: Option<u64>) {
    assert!(bob.send(Command::Looking { at: through.map(|through| (ROOM.into(), through)) }));
}

/// His app shows the message at `cursor`.
#[track_caller]
fn shows(events: &Receiver<Event>, cursor: u64) {
    next(events, "the message", |event| matches!(event, Event::Newest { line, .. } if line.cursor == cursor).then_some(()));
}

/// How many messages are unread for him, the next time his app says so.
#[track_caller]
fn unread(events: &Receiver<Event>) -> u64 {
    next(events, "the read state", |event| if let Event::ReadState { state, .. } = event { Some(state.unread) } else { None })
}

#[test]
fn what_arrives_in_front_of_the_person_is_read() {
    let (fixture, running) = Fixture::new(OFFERED | FEATURE_READ_STATE);
    let mut session = fixture.sign_in(&running, 0);
    session.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let first = session.post(ROOM, "Before Bob opens it").unwrap();

    // Long enough for a window to say that it shows a message, before the app says that it is unread.
    let (bob, bob_sees) = fixture.app(&running, 1, Duration::from_secs(1));
    next(&bob_sees, "being signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    // The room is on the screen when the app starts, but nobody opened it: what was unread stays so.
    assert!(bob.send(Command::Sync { room: ROOM.into() }));
    look(&bob, Some(first));
    assert!(bob.send(Command::Sync { room: ROOM.into() }));
    assert_eq!([unread(&bob_sees), unread(&bob_sees)], [1, 1]);
    assert!(bob.send(Command::Read { room: ROOM.into() }));
    while unread(&bob_sees) > 0 {}

    let second = session.post(ROOM, "While he looks").unwrap();
    shows(&bob_sees, second);
    look(&bob, Some(second));
    assert_eq!(unread(&bob_sees), 0, "it was never unread");

    // The window is not drawn, as in a pocket: what it did not show is not read.
    let third = session.post(ROOM, "While he does not").unwrap();
    shows(&bob_sees, third);
    assert_eq!(unread(&bob_sees), 1);
    look(&bob, None);
    look(&bob, Some(third));
    assert_eq!(unread(&bob_sees), 0, "he is back");

    let fourth = session.post(ROOM, "Two at once, of which one is drawn").unwrap();
    let fifth = session.post(ROOM, "And then the other").unwrap();
    shows(&bob_sees, fifth);
    look(&bob, Some(fourth));
    while unread(&bob_sees) != 1 {}
    look(&bob, Some(fifth));
    assert_eq!(unread(&bob_sees), 0);

    let mut elsewhere = fixture.sign_in(&running, 1);
    elsewhere.mark_unread(ROOM, fifth).unwrap();
    assert_eq!(unread(&bob_sees), 1);
    let sixth = session.post(ROOM, "And one more").unwrap();
    shows(&bob_sees, sixth);
    look(&bob, Some(sixth));
    assert_eq!(unread(&bob_sees), 2, "marked unread on another device");
    elsewhere.sync(ROOM).unwrap();
    assert_eq!(elsewhere.read_state(ROOM).unwrap().unread, 2);
    drop(bob);
    drop((session, elsewhere));
    running.stop();
}

/// A room whose conversation has a window of its own (T634) is shown and read as the open one is.
#[test]
fn a_room_beside_the_open_one_is_shown_and_read_too() {
    let (fixture, running) = Fixture::new(OFFERED | FEATURE_READ_STATE);
    let mut session = fixture.sign_in(&running, 0);
    for name in ["Plans", "Other"] {
        session.create_room(name, &[BOB.to_owned()]).unwrap();
    }
    let first = session.post(ROOM, "Before").unwrap();
    let (bob, bob_sees) = fixture.app(&running, 1, Duration::from_secs(1));
    next(&bob_sees, "being signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    assert!(bob.send(Command::Sync { room: ROOM.into() }));
    look(&bob, Some(first));
    assert!(bob.send(Command::Read { room: ROOM.into() }));
    while unread(&bob_sees) > 0 {}
    let holds = |cursor: u64| {
        move |event| match event {
            Event::Room { room, shown } if room == ROOM => {
                shown.iter().any(|entry| matches!(entry, crewcraft_client_core::room_view::Shown::Line(line) if line.cursor == cursor)).then_some(())
            }
            _ => None,
        }
    };

    assert!(bob.send(Command::Beside { rooms: vec![ROOM.into()] }));
    session.post("other", "In the open one").unwrap();
    assert!(bob.send(Command::Sync { room: "other".into() }));
    next(&bob_sees, "the open room", |event| matches!(event, Event::Room { room, shown } if room == "other" && !shown.is_empty()).then_some(()));
    let second = session.post(ROOM, "In the window beside").unwrap();
    next(&bob_sees, "the message in the window", holds(second));
    look(&bob, Some(second));
    while unread(&bob_sees) > 0 {}
    let mut elsewhere = fixture.sign_in(&running, 1);
    elsewhere.sync(ROOM).unwrap();
    assert_eq!(elsewhere.read_state(ROOM).unwrap().unread, 0);

    // Without its window it only counts.
    assert!(bob.send(Command::Beside { rooms: Vec::new() }));
    let third = session.post(ROOM, "Nobody sees this").unwrap();
    let shown = next(&bob_sees, "its count", |event| match event {
        Event::Unread { room, count: 1 } if room == ROOM => Some(false),
        event => holds(third)(event).map(|()| true),
    });
    assert!(!shown);
    drop(bob);
    drop((session, elsewhere));
    running.stop();
}
