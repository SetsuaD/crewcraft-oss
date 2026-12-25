//! T348: the app's worker reports the newest message of every room the person is in, open or not, when a newer one
//! arrives after sign-in. The window decides from that report whether to ask for a system notification
//! (`crates/desktop-ui/tests/t348_notifications_window.rs`); without the report, a room that is not open could
//! never notify.
//! Synthetic fixture provenance: CrewCraft's own T344 enrolled-device fixture, cut to one device a person. Both
//! people enroll over the network with TOTP confirmation and sign in over normal TLS. It includes real Argon2,
//! certificate issuance and enrollment, so the case may exceed one second (testing standard F5).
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
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_LIST_ROOMS, FEATURE_READ_STATE};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::room::Role;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic notification report password";
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";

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
        let path = std::env::temp_dir().join(format!("crewcraft-t348-{}-{nonce}", std::process::id()));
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

fn start(state: LabInstallation, now_ms: u64, secrets: Vec<[u8; 20]>) -> Running {
    let features = FEATURE_LIST_ROOMS | FEATURE_READ_STATE | FEATURE_CREATE_ROOMS;
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "newest message test".into() },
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
        let request = EnrollmentRequest { device_name: "Primary Device", csr: csr.der().as_ref(), password: PASSWORD, expected_spki: &spki };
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

/// A server with Alice and Bob enrolled, both in the rooms `project` and `plans`.
struct Fixture {
    _directory: Scratch,
    root_der: Vec<u8>,
    project: String,
    plans: String,
    people: [Person; 2],
    devices: Vec<Arc<dyn ResolvesClientCert>>,
}

impl Fixture {
    fn new() -> (Self, Running) {
        let directory = Scratch::new();
        let setup_time = wall_ms();
        let mut state = LabInstallation::initialize(&directory.0.join("server"), setup_time).unwrap();
        let root_der = state.issuer.root_certificate().to_vec();
        let people = [
            Person { email: ALICE, secret: [23; 20], invitation: EnrollmentCode::from_bytes([4; 20]) },
            Person { email: BOB, secret: [29; 20], invitation: EnrollmentCode::from_bytes([5; 20]) },
        ];
        for person in &people {
            let invite =
                Invite { email: person.email.into(), bootstrap_pub: person.invitation.bootstrap_public_key(), expires_ms: setup_time + 600_000 };
            state.accounts.issue_invite(invite, setup_time).unwrap();
        }
        let project = state.rooms.create_room(ALICE, "Project").unwrap();
        state.rooms.add_member(&project, ALICE, BOB, Role::Member).unwrap();
        let plans = state.rooms.create_room(ALICE, "Plans").unwrap();
        state.rooms.add_member(&plans, ALICE, BOB, Role::Member).unwrap();
        let running = start(state, setup_time, people.iter().map(|person| person.secret).collect());
        let mut fixture = Self { _directory: directory, root_der, project, plans, people, devices: Vec::new() };
        let endpoint = fixture.endpoint(&running);
        fixture.devices.push(fixture.people[0].enroll(&endpoint, &running.clock));
        fixture.devices.push(fixture.people[1].enroll(&endpoint, &running.clock));
        (fixture, running)
    }

    fn endpoint(&self, running: &Running) -> ServerEndpoint {
        ServerEndpoint::new(&running.address.to_string(), "localhost", RootFingerprint::from_der(&self.root_der), &self.root_der).unwrap()
    }

    /// Fresh credentials for the person: a sign-in code is good once, so the clock moves on first.
    fn credentials(&self, running: &Running, person: usize) -> Credentials {
        running.advance(STEP_MS);
        let code = self.people[person].code_at(clock_now(&running.clock));
        Credentials::new(self.people[person].email, PASSWORD, &code).unwrap()
    }

    fn sign_in(&self, running: &Running, person: usize) -> SignedInSession {
        self.endpoint(running).sign_in(self.devices[person].clone(), &self.credentials(running, person)).unwrap()
    }
}

/// The worker's events, all kept, so a test can also say what was never reported.
struct Reported {
    events: Receiver<Event>,
    all: Vec<Event>,
}

impl Reported {
    /// Wait for an event `want` accepts.
    fn until(&mut self, phase: &str, want: impl Fn(&Event) -> bool) -> Event {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let received = self.events.recv_timeout(left);
            assert!(received.is_ok(), "the worker did not report {phase}: {received:?}; reported so far: {:?}", self.all);
            let event = received.unwrap();
            assert!(!matches!(event, Event::Failed(_) | Event::SessionEnded), "the worker failed during {phase}: {event:?}");
            self.all.push(event.clone());
            if want(&event) {
                return event;
            }
        }
    }

    /// Wait until `room` has been read once since it was opened: `Sync` opens it and reports it as it is drawn.
    fn opened(&mut self, worker: &Worker, room: &str) {
        assert!(worker.send(Command::Sync { room: room.to_owned() }));
        self.until("a room opening", |event| matches!(event, Event::Room { room: reported, .. } if reported == room));
    }

    /// Wait for the report of `room`'s newest message at `cursor`.
    fn newest(&mut self, room: &str, cursor: u64) -> Event {
        self.until(
            "the newest message of a room",
            |event| matches!(event, Event::Newest { room: reported, line } if reported == room && line.cursor == cursor),
        )
    }

    /// The cursors reported as newest for `room` so far, in the order they came.
    fn cursors(&self, room: &str) -> Vec<u64> {
        let newest =
            |event: &Event| if let Event::Newest { room: reported, line } = event { (reported == room).then_some(line.cursor) } else { None };
        self.all.iter().filter_map(newest).collect()
    }
}

#[test]
fn the_worker_reports_the_newest_message_of_every_room_after_sign_in_and_not_what_a_room_held_before() {
    let (fixture, running) = Fixture::new();
    let (project, plans) = (fixture.project.clone(), fixture.plans.clone());
    let mut bob = fixture.sign_in(&running, 1);
    let old_plans = bob.post(&plans, "before she signed in").unwrap();
    let old_project = bob.post(&project, "before she signed in, here too").unwrap();

    let config =
        WorkerConfig { poll_interval: Duration::from_millis(50), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
    let (worker, events) = Worker::start(fixture.endpoint(&running), fixture.devices[0].clone(), config, || {}).unwrap();
    let mut reported = Reported { events, all: Vec::new() };
    assert!(worker.sign_in(fixture.credentials(&running, 0)));
    reported.until("sign-in", |event| matches!(event, Event::SignedIn { .. }));
    // Both rooms have been read once, and `project` is the open one.
    reported.opened(&worker, &plans);
    reported.opened(&worker, &project);

    // A room that is not open: the worker reports its newest message, with who wrote it and what it says.
    bob.post(&plans, "one").unwrap();
    bob.post(&plans, "two").unwrap();
    let last = bob.post(&plans, "the newest of three").unwrap();
    let Event::Newest { line, .. } = reported.newest(&plans, last) else { panic!("a newest-message report was waited for") };
    assert!(line.author.eq_ignore_ascii_case(BOB) && line.html.contains("the newest of three"), "{line:?}");
    let came = reported.cursors(&plans);
    assert!(came.iter().all(|cursor| *cursor > old_plans), "what the room held at sign-in is not news: {came:?} against {old_plans}");

    // The open room is reported the same way (whether she is looking at it is the window's to say), and so is what
    // she writes herself, which tells the window she has seen what came before.
    let incoming = bob.post(&project, "in the open room").unwrap();
    reported.newest(&project, incoming);
    assert!(worker.send(Command::Post { room: project.clone(), text: "my own answer".into() }));
    let own = reported.until("her own message", |event| matches!(event, Event::Newest { room, line } if *room == project && line.cursor > incoming));
    let Event::Newest { line, .. } = own else { panic!("a newest-message report was waited for") };
    assert!(line.author.eq_ignore_ascii_case(ALICE), "{line:?}");
    assert!(reported.cursors(&project).iter().all(|cursor| *cursor > old_project), "{:?}", reported.cursors(&project));

    // A room she is put in while signed in is news from its first message.
    let later = bob.create_room("Later", &[ALICE.to_owned()]).unwrap();
    let welcome = bob.post(&later, "welcome").unwrap();
    reported.newest(&later, welcome);
    // The worker has polled many times since the first of these: each message was reported once.
    for room in [&plans, &project, &later] {
        let came = reported.cursors(room);
        assert!(came.is_sorted_by(|earlier, newer| earlier < newer), "a message of {room} was reported twice: {came:?}");
    }

    // Signed out and in again, the rooms start from what they hold then: what came while she was signed out shows
    // in the unread counts, not as a burst of notifications.
    assert!(worker.sign_out());
    reported.until("sign-out", |event| matches!(event, Event::Disconnected));
    let missed = bob.post(&plans, "while she was signed out").unwrap();
    reported.all.clear();
    assert!(worker.sign_in(fixture.credentials(&running, 0)));
    reported.until("the second sign-in", |event| matches!(event, Event::SignedIn { .. }));
    reported.opened(&worker, &plans);
    reported.opened(&worker, &project);
    let after = bob.post(&plans, "after she signed in again").unwrap();
    reported.newest(&plans, after);
    assert!(reported.cursors(&plans).iter().all(|cursor| *cursor > missed), "{:?} against {missed}", reported.cursors(&plans));

    drop(worker);
    drop(bob);
    running.stop();
}
