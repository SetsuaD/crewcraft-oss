//! T318: people write to each other directly, and keep notes to themselves. Real parts: the network server with its journal, people
//! enrolled through the bootstrap with TOTP confirmation, and the app's signed-in sessions and connection worker.
//! Synthetic fixture provenance: CrewCraft's own T317 fixture. Real Argon2, certificate issuance, enrollment and network
//! setup make each case take more than a second (testing standard F5).
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, VecDeque};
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

use crewcraft::chat_session::ChatError;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::lab_client::LabError;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::dispatch::E_NO_SUCH_PERSON;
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
        // The clock is too coarse to tell two tests apart that start together.
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let nth = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("crewcraft-t318-{}-{nonce}-{nth}", std::process::id()));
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
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "direct message test".into() },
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
const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT;

fn labels(event: Event) -> Option<BTreeMap<String, String>> {
    if let Event::Directs { offered: true, labels } = event { Some(labels) } else { None }
}

fn opened(event: Event) -> Option<String> {
    if let Event::DirectOpened { room } = event { Some(room) } else { None }
}

fn refusal(event: Event) -> Option<String> {
    if let Event::DirectNotOpened { reason } = event { Some(reason) } else { None }
}

#[test]
fn two_people_who_open_each_other_are_in_one_room_that_says_who_it_is_with() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let mut bob = fixture.sign_in(&running, 1);
    let room = alice.open_direct(BOB).unwrap();
    assert_eq!(bob.list_rooms().unwrap().unwrap(), Vec::<String>::new(), "nothing is in it yet");
    alice.post(&room, "hello").unwrap();
    assert_eq!(bob.list_rooms().unwrap().unwrap(), [room.as_str()]);
    assert_eq!(bob.direct_people().get(&room).map(String::as_str), Some(ALICE));
    assert_eq!(bob.open_direct(ALICE).unwrap(), room);

    let notes = alice.open_direct("").unwrap();
    let group = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    alice.list_rooms().unwrap();
    let with = BTreeMap::from([(room, BOB.to_owned()), (notes, String::new())]);
    assert_eq!(alice.direct_people(), &with, "and {group} is no direct message");
    assert_eq!(alice.open_direct(DEE), Err(LabError::Chat(ChatError::Rejected(E_NO_SUCH_PERSON))));
    drop((alice, bob));
    running.stop();
}

#[test]
fn the_app_opens_a_direct_message_and_the_other_persons_app_names_it_before_showing_it() {
    let (fixture, running) = Fixture::new(OFFERED);
    let (bob, bob_sees) = fixture.app(&running, 1, POLL);
    next(&bob_sees, "sign-in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    let (alice, alice_sees) = fixture.app(&running, 0, POLL);
    assert!(next(&alice_sees, "offer", labels).is_empty());

    assert!(alice.send(Command::OpenDirect { person: BOB.into() }));
    let named = next(&alice_sees, "label", labels);
    let room = next(&alice_sees, "direct message", opened);
    assert_eq!(named, BTreeMap::from([(room.clone(), BOB.to_owned())]));
    assert!(alice.send(Command::OpenDirect { person: String::new() }));
    let named = next(&alice_sees, "label", labels);
    assert!(named[&next(&alice_sees, "notes", opened)].contains("only you"));

    assert!(alice.send(Command::Post { room: room.clone(), text: "hello".into() }));
    // His app has the name first, then the room, then its message.
    assert_eq!(
        next(&bob_sees, "label", |event| labels(event).filter(|labels| !labels.is_empty())),
        BTreeMap::from([(room.clone(), ALICE.to_owned())])
    );
    let added = next(&bob_sees, "room", |event| if let Event::RoomsAdded { rooms } = event { Some(rooms) } else { None });
    assert_eq!(added, [room.as_str()]);
    next(&bob_sees, "unread message", |event| matches!(event, Event::Unread { room: of, count: 1 } if of == room).then_some(()));

    assert!(alice.send(Command::OpenDirect { person: DEE.into() }));
    let reason = next(&alice_sees, "refusal", refusal);
    assert!(reason.contains(DEE), "it says who: {reason}");
    drop((alice, bob));
    running.stop();
}

#[test]
fn a_lost_connection_opens_nothing_and_says_so() {
    let (fixture, running) = Fixture::new(OFFERED);
    // It polls once at sign-in and then not again, so the request is what finds the server gone.
    let (alice, alice_sees) = fixture.app(&running, 0, Duration::from_secs(600));
    assert!(alice.send(Command::FindPeople { query: String::new() }));
    next(&alice_sees, "people", |event| matches!(event, Event::People { found: Some(_), .. }).then_some(()));
    running.stop();
    assert!(alice.send(Command::OpenDirect { person: BOB.into() }));
    let lost = next(&alice_sees, "answer", refusal);
    assert!(lost.contains("connection was lost"), "{lost}");
}

#[test]
fn a_server_without_the_feature_is_not_asked() {
    let (fixture, running) = Fixture::new(FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS);
    let mut alice = fixture.sign_in(&running, 0);
    assert_eq!(alice.open_direct(BOB), Err(LabError::Chat(ChatError::Unsupported)));
    assert!(alice.list_rooms().unwrap().is_some(), "the session goes on");
    let (bob, bob_sees) = fixture.app(&running, 1, POLL);
    assert!(!next(&bob_sees, "offer", |event| if let Event::Directs { offered, .. } = event { Some(offered) } else { None }));
    assert!(bob.send(Command::OpenDirect { person: ALICE.into() }));
    next(&bob_sees, "refusal", refusal);
    drop((alice, bob));
    running.stop();
}
