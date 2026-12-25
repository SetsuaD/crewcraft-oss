//! T319a: who is in a room, and adding, removing, leaving and roles. Real parts: the network server with its journal,
//! people enrolled through the bootstrap with TOTP confirmation, and the app's signed-in sessions and connection worker.
//! Synthetic fixture provenance: CrewCraft's own T317 fixture. Real Argon2, certificate issuance, enrollment and network
//! setup make each case take more than a second (testing standard F5).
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

use crewcraft::chat_session::ChatError;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::lab_client::LabError;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, MAX_FOLLOWED, Problem, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::members::{Changes, MemberChange, MemberRole};
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_LIST_ROOMS, FEATURE_MEMBERS};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::dispatch::{E_LAST_OWNER, E_NO_SUCH_PERSON, E_NO_SUCH_ROOM, E_NOT_ALLOWED};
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

use MemberChange::{Add, MakeAdmin, Remove};

fn refused(code: u16) -> Result<u64, LabError> {
    Err(LabError::Chat(ChatError::Rejected(code)))
}

/// The words of the lines `session` has read in `room`, oldest first.
fn lines(session: &mut SignedInSession, room: &str) -> Vec<String> {
    session.sync(room).unwrap();
    session.calls(room).1.into_iter().map(|(_, words)| words).collect()
}

fn gone(event: Event) -> Option<String> {
    if let Event::RoomGone { room } = event { Some(room) } else { None }
}

fn unread_in(room: &str) -> impl Fn(Event) -> Option<()> + '_ {
    move |event| matches!(event, Event::Unread { room: of, count } if of == room && count > 0).then_some(())
}

#[test]
fn people_are_listed_added_given_roles_and_removed_and_the_room_says_so() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let mut bob = fixture.sign_in(&running, 1);
    let mut cy = fixture.sign_in(&running, 2);
    assert!(alice.manages_members());
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();

    let listed = alice.list_members(&room).unwrap();
    assert_eq!((listed.mine, listed.changes, listed.more), (MemberRole::Owner, Changes::Any, false));
    assert_eq!(listed.people, [(ALICE.to_owned(), MemberRole::Owner), (BOB.to_owned(), MemberRole::Member)]);
    assert_eq!(bob.list_members(&room).unwrap().mine, MemberRole::Member);
    assert_eq!(cy.list_members(&room).err(), Some(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM))), "a room Cy is not in");

    // Only an admin or the owner changes who is in it, and only someone with an account is added.
    assert_eq!(bob.change_member(&room, CY, Add, MemberRole::Member), refused(E_NOT_ALLOWED));
    assert_eq!(alice.change_member(&room, DEE, Add, MemberRole::Member), refused(E_NO_SUCH_PERSON));
    assert_eq!(alice.change_member(&room, ALICE, Remove, MemberRole::Owner), refused(E_LAST_OWNER));
    alice.change_member(&room, CY, Add, MemberRole::Member).unwrap();
    assert_eq!(cy.list_rooms().unwrap().unwrap(), [room.as_str()]);
    alice.change_member(&room, BOB, MakeAdmin, MemberRole::Member).unwrap();
    bob.change_member(&room, CY, Remove, MemberRole::Member).unwrap();
    assert_eq!(cy.list_rooms().unwrap().unwrap(), Vec::<String>::new());
    assert_eq!(cy.sync(&room).err(), Some(LabError::Chat(ChatError::Rejected(E_NO_SUCH_ROOM))));
    bob.change_member(&room, BOB, Remove, MemberRole::Admin).unwrap();

    // Everyone still there reads what happened, in order, and none of it is a message to read.
    let said = [format!("{ALICE} added {CY}."), format!("{ALICE} made {BOB} an admin."), format!("{BOB} removed {CY}."), format!("{BOB} left.")];
    assert_eq!(lines(&mut alice, &room), said);
    assert!(alice.sync(&room).unwrap().1.is_empty(), "a line is not a message");
    assert_eq!(alice.list_members(&room).unwrap().people, [(ALICE.to_owned(), MemberRole::Owner)]);
    drop((alice, bob, cy));
    running.stop();
}

#[test]
fn the_app_drops_a_room_the_person_was_taken_out_of_and_lists_it_when_they_are_back() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let other = alice.create_room("Lunch", &[BOB.to_owned()]).unwrap();
    alice.post(&room, "hello").unwrap();
    let (bob, bob_sees) = fixture.app(&running, 1, POLL);
    next(&bob_sees, "unread message", unread_in(&room));

    alice.change_member(&room, BOB, Remove, MemberRole::Member).unwrap();
    // Its unread messages stop counting before it goes, or the tray would count them for good.
    next(&bob_sees, "unread cleared", |event| matches!(event, Event::Unread { room: of, count: 0 } if of == room).then_some(()));
    assert_eq!(next(&bob_sees, "room gone", gone), room, "only the room he was taken out of");
    // What he sends there now is handed back, not lost and not sent.
    assert!(bob.send(Command::Post { room: room.clone(), text: "are you there".into() }));
    let unsent =
        next(
            &bob_sees,
            "unsent message",
            |event| {
                if let Event::PostFailed { room, text, problem } = event { Some((room, text, problem)) } else { None }
            },
        );
    assert_eq!(unsent, (room.clone(), "are you there".to_owned(), Problem::NotInRoom));
    assert_eq!(lines(&mut alice, &room).last().map(String::as_str), Some(format!("{ALICE} removed {BOB}.").as_str()));
    // The other room goes on.
    assert!(bob.send(Command::Post { room: other.clone(), text: "lunch?".into() }));
    next(&bob_sees, "post", |event| matches!(event, Event::Posted { room: to, .. } if to == other).then_some(()));

    alice.change_member(&room, BOB, Add, MemberRole::Member).unwrap();
    let added = next(&bob_sees, "room back", |event| if let Event::RoomsAdded { rooms } = event { Some(rooms) } else { None });
    assert_eq!(added, [room.as_str()]);
    assert!(bob.send(Command::Post { room: room.clone(), text: "back".into() }));
    next(&bob_sees, "post", |event| matches!(event, Event::Posted { room: to, .. } if to == room).then_some(()));
    drop((alice, bob));
    running.stop();
}

#[test]
fn after_a_lost_connection_the_app_says_which_room_went_meanwhile() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let kept = alice.create_room("Lunch", &[BOB.to_owned()]).unwrap();
    alice.post(&room, "hello").unwrap();
    alice.post(&kept, "hello").unwrap();
    let (bob, bob_sees) = fixture.app(&running, 1, POLL);
    next(&bob_sees, "unread message", unread_in(&room));
    drop(alice);

    // The server goes away, Bob is taken out of one room, and it comes back where it was.
    let (address, was) = (running.address.to_string(), clock_now(&running.clock));
    running.stop();
    let mut state = fixture.reopen();
    state.rooms.remove_member(&room, ALICE, BOB).unwrap();
    let running = start_at(&address, state, was.saturating_add(STEP_MS), OFFERED, Vec::new());
    let rooms = next(&bob_sees, "session resumed", |event| if let Event::SignedIn { rooms, .. } = event { Some(rooms) } else { None });
    assert_eq!(rooms, [kept.as_str()]);
    assert_eq!(next(&bob_sees, "room gone", gone), room);
    drop(bob);
    running.stop();
}

#[test]
fn a_reconnection_keeps_the_rooms_on_screen_when_the_person_is_in_more_than_the_app_shows() {
    let (fixture, running) = Fixture::new(OFFERED);
    let (address, was) = (running.address.to_string(), clock_now(&running.clock));
    running.stop();
    let mut state = fixture.reopen();
    for n in 0..MAX_FOLLOWED {
        let room = state.rooms.create_room(ALICE, &format!("Room {n:02}")).unwrap();
        state.rooms.add_member(&room, ALICE, BOB, Role::Member).unwrap();
    }
    let running = start_at(&address, state, was.saturating_add(STEP_MS), OFFERED, Vec::new());
    let (bob, bob_sees) = fixture.app(&running, 1, POLL);
    let signed_in = |event| if let Event::SignedIn { rooms, .. } = event { Some(rooms) } else { None };
    let shown = next(&bob_sees, "signed in", signed_in);
    assert_eq!(shown.len(), MAX_FOLLOWED);

    // While the server is away he is put in one more room, whose name sorts before all of them.
    let was = clock_now(&running.clock);
    running.stop();
    let mut state = fixture.reopen();
    let extra = state.rooms.create_room(ALICE, "A first").unwrap();
    state.rooms.add_member(&extra, ALICE, BOB, Role::Member).unwrap();
    assert!(shown.iter().all(|room| extra < *room), "the new room would take a place by its name");
    let running = start_at(&address, state, was.saturating_add(STEP_MS), OFFERED, Vec::new());
    assert_eq!(next(&bob_sees, "session resumed", signed_in), shown, "no room he is still in left the screen");
    drop(bob);
    running.stop();
}

#[test]
fn a_server_without_the_feature_is_not_asked() {
    let (fixture, running) = Fixture::new(FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS);
    let mut alice = fixture.sign_in(&running, 0);
    assert!(!alice.manages_members());
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    assert_eq!(alice.list_members(&room).err(), Some(LabError::Chat(ChatError::Unsupported)));
    assert_eq!(alice.change_member(&room, BOB, Remove, MemberRole::Member), Err(LabError::Chat(ChatError::Unsupported)));
    assert_eq!(alice.list_rooms().unwrap().unwrap(), [room.as_str()], "the session goes on, and nothing changed");
    drop(alice);
    running.stop();
}
