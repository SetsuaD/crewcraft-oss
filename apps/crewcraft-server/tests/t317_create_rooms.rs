//! T317: people make group rooms and pick who is in them. Real parts: the network server with its journal, people
//! enrolled through the bootstrap with TOTP confirmation, and the app's signed-in sessions and connection worker.
//! Synthetic fixture provenance: CrewCraft's own T352 fixture. Real Argon2, certificate issuance, enrollment and network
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
use crewcraft::worker::{Event, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_LIST_ROOMS};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::dispatch::{E_BAD_NAME, E_NO_SUCH_PERSON};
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
const PASSWORD: &str = "synthetic new room password";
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
        let path = std::env::temp_dir().join(format!("crewcraft-t317-{}-{nonce}-{nth}", std::process::id()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "new room test".into() },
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

fn names(people: &[&str]) -> Vec<String> {
    people.iter().map(|person| (*person).to_owned()).collect()
}

/// Fast enough that a test does not wait for it.
const POLL: Duration = Duration::from_millis(50);
const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS;

#[test]
fn anyone_signed_in_makes_a_room_with_people_who_have_an_account() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    assert_eq!(alice.find_people("").unwrap().people, [BOB, CY], "neither Alice herself nor someone who has not joined");
    assert_eq!(alice.find_people("BOB").unwrap().people, [BOB]);

    let refused = |code| Err(LabError::Chat(ChatError::Rejected(code)));
    assert_eq!(alice.create_room("Plans", &names(&[BOB, DEE])), refused(E_NO_SUCH_PERSON));
    assert_eq!(alice.create_room(&"n".repeat(65), &names(&[BOB])), refused(E_BAD_NAME));
    assert_eq!(alice.list_rooms().unwrap().unwrap(), Vec::<String>::new(), "a refused room is not made");

    let room = alice.create_room("Plans", &names(&[BOB])).unwrap();
    alice.post(&room, "welcome").unwrap();
    let mut bob = fixture.sign_in(&running, 1);
    let mut cy = fixture.sign_in(&running, 2);
    assert_eq!(bob.list_rooms().unwrap().unwrap(), [room.as_str()]);
    bob.post(&room, "thanks").unwrap();
    assert_eq!(cy.list_rooms().unwrap().unwrap(), Vec::<String>::new());
    drop((alice, bob, cy));
    running.stop();

    let state = fixture.reopen();
    let members = state.rooms.server().room(&room).unwrap().members();
    assert_eq!(members, [(ALICE.to_owned(), Role::Owner), (BOB.to_owned(), Role::Member)]);
}

#[test]
fn the_app_makes_a_room_and_the_people_in_it_see_it_without_signing_in_again() {
    let (fixture, running) = Fixture::new(OFFERED);
    // Bob is in no room at all, which is when his app has the least reason to ask the server for anything.
    let (_bob, bob_sees) = fixture.app(&running, 1, POLL);
    next(&bob_sees, "sign-in", |event| matches!(event, Event::SignedIn { rooms, .. } if rooms.is_empty()).then_some(()));
    let (alice, alice_sees) = fixture.app(&running, 0, POLL);
    let offered = |event| if let Event::CreateRoomsOffered(offered) = event { Some(offered) } else { None };
    assert!(next(&alice_sees, "offer", offered));

    assert!(alice.send(Command::FindPeople { query: "bob".into() }));
    let found = next(&alice_sees, "people", |event| if let Event::People { query, found } = event { Some((query, found.unwrap())) } else { None });
    assert_eq!((found.0.as_str(), found.1.people), ("bob", names(&[BOB])));

    let refusal = |event| if let Event::RoomNotMade { reason } = event { Some(reason) } else { None };
    assert!(alice.send(Command::CreateRoom { name: "Plans".into(), people: names(&[BOB, DEE]) }));
    let reason = next(&alice_sees, "refusal", refusal);
    assert!(reason.contains(DEE) && !reason.contains(BOB), "it says who: {reason}");

    assert!(alice.send(Command::CreateRoom { name: "Plans".into(), people: names(&[BOB]) }));
    let room = next(&alice_sees, "new room", |event| if let Event::RoomMade { room } = event { Some(room) } else { None });
    let added = next(&bob_sees, "added room", |event| if let Event::RoomsAdded { rooms } = event { Some(rooms) } else { None });
    assert_eq!(added, [room.as_str()]);
    // From now on it is followed like any other room.
    assert!(alice.send(Command::Post { room: room.clone(), text: "welcome".into() }));
    next(&bob_sees, "unread message", |event| matches!(event, Event::Unread { room: of, count: 1 } if of == room).then_some(()));
    drop((alice, _bob));
    running.stop();
}

#[test]
fn a_connection_lost_before_the_answer_says_the_room_may_have_been_made() {
    let (fixture, running) = Fixture::new(OFFERED);
    // It polls once at sign-in and then not again, so the request is what finds the server gone.
    let (alice, alice_sees) = fixture.app(&running, 0, Duration::from_secs(600));
    assert!(alice.send(Command::FindPeople { query: String::new() }));
    next(&alice_sees, "people", |event| matches!(event, Event::People { found: Some(_), .. }).then_some(()));
    running.stop();
    let refusal = |event| if let Event::RoomNotMade { reason } = event { Some(reason) } else { None };
    assert!(alice.send(Command::CreateRoom { name: "Plans".into(), people: Vec::new() }));
    let lost = next(&alice_sees, "answer", refusal);
    assert!(lost.contains("Look for the room"), "{lost}");
    // Now the app knows it is not connected: nothing was sent.
    assert!(alice.send(Command::CreateRoom { name: "Plans".into(), people: Vec::new() }));
    let unsent = next(&alice_sees, "answer", refusal);
    assert!(unsent.contains("no room was made"), "{unsent}");
}

#[test]
fn a_server_without_the_feature_is_not_asked() {
    let (fixture, running) = Fixture::new(FEATURE_LIST_ROOMS);
    let mut alice = fixture.sign_in(&running, 0);
    assert_eq!(alice.create_room("Plans", &[]), Err(LabError::Chat(ChatError::Unsupported)));
    assert!(alice.list_rooms().unwrap().is_some(), "the session goes on");
    let (bob, bob_sees) = fixture.app(&running, 1, POLL);
    let offered = |event| if let Event::CreateRoomsOffered(offered) = event { Some(offered) } else { None };
    assert!(!next(&bob_sees, "offer", offered));
    assert!(bob.send(Command::CreateRoom { name: "Plans".into(), people: Vec::new() }));
    next(&bob_sees, "refusal", |event| matches!(event, Event::RoomNotMade { .. }).then_some(()));
    drop((alice, bob));
    running.stop();
}
