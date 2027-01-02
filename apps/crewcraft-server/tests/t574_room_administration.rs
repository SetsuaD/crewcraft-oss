//! T574: an administrator looks after rooms they are not in: finds them, sees who is there, changes roles and takes people out,
//! all of it with their name in the audit log and changes in the room too.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::people_commands::run;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft::worker::{Event, Installed, Worker, WorkerConfig};
use crewcraft_bootstrap::Environment;
use crewcraft_client_core::administration::AdminAct;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::members::{MemberChange, MemberRole};
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE};
use crewcraft_server::administration::{Administered as Done, Asking, administer};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::room::Role;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use crewcraft_ui_model::Command;
use crewcraft_ui_model::administration::Administered;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t574-{}-{nonce}", std::process::id()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "people test".into() },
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

/// Three enrolled people: Alice, an administrator, Bob, a moderator, and Cy.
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
        let mut state = fixture.reopen();
        assert_eq!(state.accounts.set_administrator(ALICE, true), Ok(true));
        assert_eq!(state.accounts.set_moderator(BOB, true), Ok(true));
        let running = start(state, wall_ms().saturating_add(STEP_MS), features, vec![[29; 20]]);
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

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_MEMBERS | FEATURE_MORE;

/// What the audit log has under Alice's name.
fn audited(fixture: &Fixture) -> Vec<String> {
    let entries = crewcraft_server::audit_file::read(&fixture.directory.0.join("server")).unwrap();
    entries.into_iter().filter(|entry| entry.actor == ALICE).map(|entry| entry.action).collect()
}

#[test]
fn an_administrator_looks_after_a_room_by_commands() {
    let (fixture, running) = Fixture::new(OFFERED);
    let endpoint = fixture.endpoint(&running);
    let (mut alice, mut bob, mut cy) = (fixture.sign_in(&running, 0), fixture.sign_in(&running, 1), fixture.sign_in(&running, 2));
    let gate = cy.create_room("Gate house", &[BOB.to_owned()]).unwrap();
    let own = cy.create_room("Alone", &[]).unwrap();
    assert!(run(&mut bob, &endpoint, "server-rooms").unwrap().is_err(), "a moderator is no administrator");
    let mut done = |command: &str| run(&mut alice, &endpoint, command).unwrap();

    assert_eq!(done("server-rooms"), Ok(format!("{own} Alone: 1 person, owner {CY}\n{gate} Gate house: 2 people, owner {CY}")));
    assert_eq!(done("server-rooms gate h"), Ok(format!("{gate} Gate house: 2 people, owner {CY}")));
    assert_eq!(done(&format!("server-rooms {BOB}")), Ok(format!("{gate} Gate house: 2 people, owner {CY}")));
    assert_eq!(done("server-rooms nothing like it"), Ok("No rooms.".into()));
    assert_eq!(done(&format!("server-room {gate}")), Ok(format!("{BOB}: member\n{CY}: owner")));
    assert!(done("server-room nowhere").unwrap_err().starts_with("There is no such room"));
    assert!(done(&format!("server-room {gate} remove {CY}")).unwrap_err().starts_with("A room keeps an owner"));
    assert!(done(&format!("server-room {gate} owner {ALICE}")).unwrap_err().starts_with("They are not in the room"));

    let line = "The room has a line that says you did it.";
    assert_eq!(done(&format!("server-room {gate} owner {BOB}")), Ok(format!("{BOB} is now an owner. {line}")));
    assert_eq!(done(&format!("server-room {gate} owner {BOB}")), Ok("It was so already.".into()));
    assert_eq!(done(&format!("server-room {gate} remove {CY}")), Ok(format!("Removed {CY}. {line}")));
    assert_eq!(cy.list_rooms().unwrap().unwrap(), std::slice::from_ref(&own), "they are out at once");
    assert_eq!(alice.list_rooms().unwrap().unwrap(), Vec::<String>::new(), "looking after a room puts nobody in it");

    let looked = format!("room.people {gate}");
    let expected = [
        "room.list".to_owned(),
        "room.list gate h".into(),
        format!("room.list {BOB}"),
        "room.list nothing like it".into(),
        looked.clone(),
        looked.clone(),
        looked.clone(),
        looked.clone(),
        format!("room.role {gate} owner {BOB}"),
        looked.clone(),
        looked,
        format!("room.remove {gate} {CY}"),
    ];
    assert_eq!(audited(&fixture), expected);
    drop((alice, bob, cy));
    running.stop();
    let state = fixture.reopen();
    assert_eq!(state.rooms.server().room(&gate).unwrap().members(), [(BOB.to_owned(), Role::Owner)]);
}

#[test]
fn the_app_is_told_and_nothing_is_seen_or_done_that_cannot_be_recorded() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut cy = fixture.sign_in(&running, 2);
    let gate = cy.create_room("Gate", &[BOB.to_owned()]).unwrap();
    drop(cy);
    let installed = Installed::kept_nowhere();
    let started = Worker::start_installed(fixture.endpoint(&running), fixture.devices[0].clone(), WorkerConfig::default(), installed, || {});
    let (worker, events) = started.unwrap();
    assert!(worker.sign_in(fixture.credentials(&running, 0)));
    let make = |person: &str, change, seen| AdminAct::RoomMember { room: gate.clone(), person: person.into(), change, seen };
    let told = |act: AdminAct| {
        assert!(worker.send(Command::Administer(act.clone())));
        let end = Instant::now() + WAIT;
        loop {
            let event = events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap();
            if let Event::Administered { act: asked, answer } = event {
                assert_eq!(asked, act);
                return answer;
            }
        }
    };
    let look = AdminAct::RoomPeople { room: gate.clone() };
    let all = AdminAct::Rooms { contains: String::new(), after: String::new() };
    let Ok(Administered::Rooms { rooms, more: false }) = told(all.clone()) else { panic!() };
    assert_eq!((rooms[0].room.as_str(), rooms[0].people, rooms[0].owner.as_str()), (gate.as_str(), 2, CY));
    let people = vec![(BOB.to_owned(), MemberRole::Member), (CY.to_owned(), MemberRole::Owner)];
    assert_eq!(told(look.clone()), Ok(Administered::RoomPeople { people, more: false }));
    let old = told(make(BOB, MemberChange::MakeOwner, MemberRole::Admin));
    assert_eq!(old, Err("They have another role by now. Look at the room again.".into()));
    assert_eq!(told(make(BOB, MemberChange::MakeAdmin, MemberRole::Member)), Ok(Administered::Done(1)));
    drop(worker);
    running.stop();

    let mut state = fixture.reopen();
    let rooms = Mutex::new(state.rooms);
    let asking = |user| Asking { user, authorizer: false, organization: false, audit: None, rooms: &rooms, look: None, now_ms: wall_ms() };
    let remove = make(BOB, MemberChange::Remove, MemberRole::Admin);
    for act in [&all, &look, &remove] {
        assert_eq!(administer(&mut state.accounts, &asking(ALICE), act), Done::Refused(99), "{act:?}");
        assert_eq!(administer(&mut state.accounts, &asking(BOB), act), Done::Refused(3), "{act:?}");
    }
    assert_eq!(rooms.lock().unwrap().server().room(&gate).unwrap().role(BOB), Some(Role::Admin));
}
