//! T319b: what the app's connection worker tells the Members pane, and what it does for it. Real parts: the network
//! server with its journal, people enrolled through the bootstrap with TOTP confirmation, and the app's signed-in
//! sessions and connection worker. Synthetic fixture provenance: CrewCraft's own T319a fixture. Real Argon2, certificate
//! issuance, enrollment and network setup make each case take more than a second (testing standard F5).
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
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MEMBERS};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t319a-{}-{nonce}", std::process::id()));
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
const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_MEMBERS;

use MemberChange::{Add, MakeAdmin, MakeOwner, Remove};
use MemberRole::{Admin, Member, Owner};

/// Who the app says is in `room`, the next time it says so.
#[track_caller]
fn people(events: &Receiver<Event>, room: &str) -> (MemberRole, Vec<(String, MemberRole)>) {
    next(events, "members", |event| match event {
        Event::Members { room: of, members } if of == room => Some((members.mine, members.people)),
        _ => None,
    })
}

fn all(people: &[(&str, MemberRole)]) -> Vec<(String, MemberRole)> {
    people.iter().map(|(person, role)| ((*person).to_owned(), *role)).collect()
}

/// What became of the next change the app was asked for: the person and the change, and why it was not made.
#[track_caller]
fn answer(events: &Receiver<Event>) -> (String, MemberChange, Option<String>) {
    next(events, "answer to a change", |event| match event {
        Event::MemberChanged { person, change, .. } => Some((person, change, None)),
        Event::MemberNotChanged { person, change, reason, .. } => Some((person, change, Some(reason))),
        _ => None,
    })
}

fn ask(app: &Worker, room: &str, person: &str, change: MemberChange, seen: MemberRole) {
    assert!(app.send(Command::ChangeMember { room: room.to_owned(), person: person.to_owned(), change, seen }));
}

/// Whether the server offers the Members pane, as the app says before it says the person is signed in.
#[track_caller]
fn offered(events: &Receiver<Event>) -> bool {
    let offered = next(events, "members offered", |event| if let Event::MembersOffered(offered) = event { Some(offered) } else { None });
    next(events, "signed in", |event| matches!(event, Event::SignedIn { .. }).then_some(()));
    offered
}

#[test]
fn the_open_pane_is_told_who_is_in_the_room_and_again_when_someone_else_changes_it() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let (bob, bob_sees) = fixture.app(&running, 1, POLL);
    assert!(offered(&bob_sees));
    assert!(bob.send(Command::ShowMembers { room: Some(room.clone()) }));
    assert_eq!(people(&bob_sees, &room), (Member, all(&[(ALICE, Owner), (BOB, Member)])));

    // Bob did nothing: the room's own line brings the new list.
    alice.change_member(&room, CY, Add, Member).unwrap();
    assert_eq!(people(&bob_sees, &room).1, all(&[(ALICE, Owner), (BOB, Member), (CY, Member)]));
    alice.change_member(&room, BOB, MakeAdmin, Member).unwrap();
    assert_eq!(people(&bob_sees, &room), (Admin, all(&[(ALICE, Owner), (BOB, Admin), (CY, Member)])));

    // A change that wrote no line, made while the server was away, shows too once the app is back.
    drop(alice);
    let (address, was) = (running.address.to_string(), clock_now(&running.clock));
    running.stop();
    let mut state = fixture.reopen();
    state.rooms.remove_member(&room, ALICE, CY).unwrap();
    let running = start_at(&address, state, was.saturating_add(STEP_MS), OFFERED, Vec::new());
    assert_eq!(people(&bob_sees, &room).1, all(&[(ALICE, Owner), (BOB, Admin)]));

    // Taken out with the pane open, the room goes, and so does the pane's room: asking again says he is not in it.
    let mut alice = fixture.sign_in(&running, 0);
    alice.change_member(&room, BOB, Remove, Admin).unwrap();
    assert_eq!(next(&bob_sees, "room gone", |event| if let Event::RoomGone { room } = event { Some(room) } else { None }), room);
    assert!(bob.send(Command::ShowMembers { room: Some(room.clone()) }));
    let failed =
        next(&bob_sees, "members failed", |event| if let Event::MembersFailed { room, reason } = event { Some((room, reason)) } else { None });
    assert_eq!(failed, (room, "You are no longer in this room.".to_owned()));
    drop((alice, bob));
    running.stop();
}

#[test]
fn a_change_asked_for_in_the_pane_is_always_answered_and_the_list_follows() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut bob = fixture.sign_in(&running, 1);
    let (alice, alice_sees) = fixture.app(&running, 0, POLL);
    assert!(offered(&alice_sees));
    assert!(alice.send(Command::CreateRoom { name: "Plans".into(), people: vec![BOB.to_owned()] }));
    let room = next(&alice_sees, "room made", |event| if let Event::RoomMade { room } = event { Some(room) } else { None });
    assert!(alice.send(Command::ShowMembers { room: Some(room.clone()) }));
    assert_eq!(people(&alice_sees, &room), (Owner, all(&[(ALICE, Owner), (BOB, Member)])));

    ask(&alice, &room, CY, Add, Member);
    assert_eq!(answer(&alice_sees), (CY.to_owned(), Add, None));
    assert_eq!(people(&alice_sees, &room).1, all(&[(ALICE, Owner), (BOB, Member), (CY, Member)]));

    // Someone who cannot use the server, the role Bob no longer has, and the only owner leaving: each is refused in
    // words about that change, and nothing is changed.
    ask(&alice, &room, DEE, Add, Member);
    assert_eq!(answer(&alice_sees), (DEE.to_owned(), Add, Some(format!("{DEE} cannot be added: they cannot use this server."))));
    bob.change_member(&room, BOB, Remove, Member).unwrap();
    assert_eq!(people(&alice_sees, &room).1, all(&[(ALICE, Owner), (CY, Member)]));
    ask(&alice, &room, BOB, MakeAdmin, Member);
    assert_eq!(answer(&alice_sees), (BOB.to_owned(), MakeAdmin, Some(format!("{BOB} is no longer in this room."))));
    ask(&alice, &room, ALICE, Remove, Owner);
    assert_eq!(answer(&alice_sees), (ALICE.to_owned(), Remove, Some("A room needs an owner. Make someone else an owner first.".to_owned())));

    // With another owner she leaves: the answer comes, then the room goes.
    ask(&alice, &room, CY, MakeOwner, Member);
    assert_eq!(answer(&alice_sees), (CY.to_owned(), MakeOwner, None));
    assert_eq!(people(&alice_sees, &room).1, all(&[(ALICE, Owner), (CY, Owner)]));
    ask(&alice, &room, ALICE, Remove, Owner);
    assert_eq!(answer(&alice_sees), (ALICE.to_owned(), Remove, None));
    assert_eq!(next(&alice_sees, "room gone", |event| if let Event::RoomGone { room } = event { Some(room) } else { None }), room);
    let mut cy = fixture.sign_in(&running, 2);
    assert_eq!(cy.list_members(&room).unwrap().people, all(&[(CY, Owner)]));
    drop((alice, bob, cy));
    running.stop();
}

#[test]
fn a_server_without_the_feature_is_not_asked_and_the_app_says_so() {
    let (fixture, running) = Fixture::new(FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS);
    let mut bob = fixture.sign_in(&running, 1);
    let room = bob.create_room("Plans", &[ALICE.to_owned()]).unwrap();
    let (alice, alice_sees) = fixture.app(&running, 0, POLL);
    assert!(!offered(&alice_sees));
    assert!(alice.send(Command::ShowMembers { room: Some(room.clone()) }));
    let failed = next(&alice_sees, "members failed", |event| if let Event::MembersFailed { reason, .. } = event { Some(reason) } else { None });
    assert_eq!(failed, "This server does not say who is in a room.");
    ask(&alice, &room, BOB, Remove, Member);
    assert!(answer(&alice_sees).2.is_some(), "it is answered, as not made");
    // The connection goes on.
    assert!(alice.send(Command::Post { room: room.clone(), text: "still here".into() }));
    next(&alice_sees, "post", |event| matches!(event, Event::Posted { room: to, .. } if to == room).then_some(()));
    drop((alice, bob));
    running.stop();
}
