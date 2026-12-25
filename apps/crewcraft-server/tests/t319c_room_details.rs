//! T319c: what the app's connection worker tells the window about its rooms' names and topics, and what it does when
//! the person changes one. Real parts: the network server with its journal, people enrolled through the bootstrap with
//! TOTP confirmation, and the app's signed-in sessions and connection worker. Synthetic fixture provenance: CrewCraft's
//! own T319a fixture. Real Argon2, certificate issuance, enrollment and network setup make each case take more than a
//! second (testing standard F5).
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

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_ROOM_DETAILS};
use crewcraft_proto::room_details::Detail;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t319c-{}-{nonce}", std::process::id()));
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
const WITHOUT: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_MEMBERS;
const OFFERED: u32 = WITHOUT | FEATURE_ROOM_DETAILS;

use Detail::{Name, Topic};

type Details = BTreeMap<String, (String, String)>;

fn named(rooms: &[(&str, &str, &str)]) -> Details {
    rooms.iter().map(|(room, name, topic)| ((*room).to_owned(), ((*name).to_owned(), (*topic).to_owned()))).collect()
}

/// What the app next says its rooms are called.
#[track_caller]
fn details(events: &Receiver<Event>) -> Details {
    next(events, "room details", |event| if let Event::RoomDetails { details, .. } = event { Some(details) } else { None })
}

/// What the app says before it says the person is signed in: whether names can be changed, and what the rooms are
/// called. `None` when it said nothing of them by then.
#[track_caller]
fn at_sign_in(events: &Receiver<Event>) -> Option<(bool, Details)> {
    let said = std::cell::RefCell::new(None);
    next(events, "signed in", |event| match event {
        Event::RoomDetails { offered, details } => {
            *said.borrow_mut() = Some((offered, details));
            None
        }
        Event::SignedIn { .. } => Some(()),
        _ => None,
    });
    said.into_inner()
}

/// What became of the next change the app was asked for (the reason when it was not made), and what the app last said
/// its rooms are called before it answered.
#[track_caller]
fn answer(events: &Receiver<Event>) -> ((String, Detail, Option<String>), Option<Details>) {
    let said = std::cell::RefCell::new(None);
    let answer = next(events, "answer to a change", |event| match event {
        Event::RoomDetails { details, .. } => {
            *said.borrow_mut() = Some(details);
            None
        }
        Event::RoomDescribed { room, what } => Some((room, what, None)),
        Event::RoomNotDescribed { room, what, reason } => Some((room, what, Some(reason))),
        _ => None,
    });
    (answer, said.into_inner())
}

fn ask(app: &Worker, room: &str, what: Detail, text: &str) {
    assert!(app.send(Command::DescribeRoom { room: room.to_owned(), what, text: text.to_owned() }));
}

#[test]
fn the_app_knows_what_its_rooms_are_called_at_sign_in_and_when_someone_changes_one() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    alice.describe_room(&room, Topic, "what we ship").unwrap();
    let (bob, bob_sees) = fixture.app(&running, 1, POLL);
    assert_eq!(at_sign_in(&bob_sees), Some((true, named(&[(&room, "Plans", "what we ship")]))), "before the rooms are shown");

    // Bob did nothing: the room's own line brings the new name, and then the topic going.
    alice.describe_room(&room, Name, "Plans for May").unwrap();
    assert_eq!(details(&bob_sees), named(&[(&room, "Plans for May", "what we ship")]));
    alice.describe_room(&room, Topic, "").unwrap();
    assert_eq!(details(&bob_sees), named(&[(&room, "Plans for May", "")]));

    // A room he is put in is named before the app shows it.
    let second = alice.create_room("Second room", &[BOB.to_owned()]).unwrap();
    let said = std::cell::RefCell::new(None);
    next(&bob_sees, "the second room", |event| match event {
        Event::RoomDetails { details, .. } => {
            *said.borrow_mut() = Some(details);
            None
        }
        Event::RoomsAdded { rooms } => Some(rooms),
        _ => None,
    });
    assert_eq!(said.into_inner(), Some(named(&[(&room, "Plans for May", ""), (&second, "Second room", "")])));

    // A change made while the app could not reach the server shows once it can.
    drop(alice);
    let (address, was) = (running.address.to_string(), clock_now(&running.clock));
    running.stop();
    let mut state = fixture.reopen();
    state.rooms.describe_room(ALICE, &second, Name, "Renamed meanwhile", was).unwrap();
    let running = start_at(&address, state, was.saturating_add(STEP_MS), OFFERED, Vec::new());
    assert_eq!(details(&bob_sees), named(&[(&room, "Plans for May", ""), (&second, "Renamed meanwhile", "")]));
    drop(bob);
    running.stop();
}

#[test]
fn a_change_asked_for_in_the_app_is_always_answered_and_the_new_name_comes_first() {
    let (fixture, running) = Fixture::new(OFFERED);
    let (alice, alice_sees) = fixture.app(&running, 0, POLL);
    at_sign_in(&alice_sees);
    assert!(alice.send(Command::CreateRoom { name: "Plans".into(), people: vec![BOB.to_owned()] }));
    // A room the person makes is named before the window is told to open it.
    let made = std::cell::RefCell::new(None);
    let room = next(&alice_sees, "room made", |event| match event {
        Event::RoomDetails { details, .. } => {
            *made.borrow_mut() = Some(details);
            None
        }
        Event::RoomMade { room } => Some(room),
        _ => None,
    });
    assert_eq!(made.into_inner(), Some(named(&[(&room, "Plans", "")])));

    ask(&alice, &room, Name, "Plans for May");
    let (answered, said) = answer(&alice_sees);
    assert_eq!(answered, (room.clone(), Name, None));
    assert_eq!(said, Some(named(&[(&room, "Plans for May", "")])), "the window has the name when it is told");
    ask(&alice, &room, Topic, "what we ship");
    let (answered, said) = answer(&alice_sees);
    assert_eq!(answered, (room.clone(), Topic, None));
    assert_eq!(said, Some(named(&[(&room, "Plans for May", "what we ship")])));

    // Each refusal is in words about that change, and nothing is changed.
    ask(&alice, &room, Name, "two\nlines");
    let refused = answer(&alice_sees).0;
    assert_eq!(
        refused,
        (room.clone(), Name, Some("A room name is 1 to 64 characters on one line, none of them invisible. The room was not renamed.".to_owned()))
    );
    ask(&alice, &room, Name, "Plans for\u{202e} May");
    assert_eq!(answer(&alice_sees).0, refused, "a character that turns the text around is refused in the same words");
    ask(&alice, &room, Topic, &"t".repeat(4000));
    let refused = answer(&alice_sees).0;
    assert_eq!(
        refused,
        (room.clone(), Topic, Some("A topic is at most 200 characters on one line, none of them invisible. The topic was not changed.".to_owned()))
    );
    let (bob_app, bob_sees) = fixture.app(&running, 1, POLL);
    assert_eq!(at_sign_in(&bob_sees), Some((true, named(&[(&room, "Plans for May", "what we ship")]))));
    ask(&bob_app, &room, Name, "Bob's room");
    let refused = answer(&bob_sees).0;
    assert_eq!(refused, (room.clone(), Name, Some("Only an admin or an owner of this room can change its name or topic.".to_owned())));

    // A direct message is named for its people.
    assert!(alice.send(Command::OpenDirect { person: BOB.into() }));
    let direct = next(&alice_sees, "the direct message", |event| if let Event::DirectOpened { room } = event { Some(room) } else { None });
    ask(&alice, &direct, Topic, "ours");
    let refused = answer(&alice_sees).0;
    assert_eq!(refused.2.as_deref(), Some("This conversation is named for its people. Its name and topic cannot be changed."));
    drop((alice, bob_app));
    running.stop();
}

#[test]
fn a_server_without_the_feature_is_not_asked_and_the_app_says_so() {
    let (fixture, running) = Fixture::new(WITHOUT);
    let mut bob = fixture.sign_in(&running, 1);
    let room = bob.create_room("Plans", &[ALICE.to_owned()]).unwrap();
    let (alice, alice_sees) = fixture.app(&running, 0, POLL);
    assert_eq!(at_sign_in(&alice_sees), Some((false, Details::new())), "the window is told there is nothing to change");
    ask(&alice, &room, Name, "Renamed");
    let reason = answer(&alice_sees).0.2;
    assert_eq!(reason.as_deref(), Some("This server does not let the app change a room's name or topic."));
    // The connection goes on.
    assert!(alice.send(Command::Post { room: room.clone(), text: "still here".into() }));
    next(&alice_sees, "post", |event| matches!(event, Event::Posted { room: to, .. } if to == room).then_some(()));
    drop((alice, bob));
    running.stop();
}
