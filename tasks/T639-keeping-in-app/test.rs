//! T639: an administrator says in the app how long messages are kept, with their name in the audit log, and everybody in a room
//! is told how long it keeps them.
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
use crewcraft_proto::keeping::{Keep, Kept};
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE, FEATURE_ROOM_DETAILS};
use crewcraft_server::administration::{Administered as Done, Asking, administer};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::keeping::Period;
use crewcraft_server_core::new_room::Accounts;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t639-{}-{nonce}", std::process::id()));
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

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_MEMBERS | FEATURE_ROOM_DETAILS | FEATURE_MORE;

/// What the audit log has under Alice's name.
fn audited(fixture: &Fixture) -> Vec<String> {
    let entries = crewcraft_server::audit_file::read(&fixture.directory.0.join("server")).unwrap();
    entries.into_iter().filter(|entry| entry.actor == ALICE).map(|entry| entry.action).collect()
}

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Cy's rooms, by short name: the gate house, with Bob and two messages from 100 days ago, and one of their own with one.
fn with_old_messages() -> (Fixture, Running, String, String) {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut cy = fixture.sign_in(&running, 2);
    let gate = cy.create_room("Gate house", &[BOB.to_owned()]).unwrap();
    let own = cy.create_room("Alone", &[]).unwrap();
    drop(cy);
    running.stop();
    let mut state = fixture.reopen();
    for (room, text) in [(&gate, "one"), (&gate, "two"), (&own, "three")] {
        state.rooms.post(room, CY, text, wall_ms() - 100 * DAY_MS).unwrap();
        state.rooms.post(room, CY, "new", wall_ms()).unwrap();
    }
    let running = start(state, wall_ms().saturating_add(2 * STEP_MS), OFFERED, vec![[31; 20]]);
    (fixture, running, gate, own)
}

#[test]
fn an_administrator_sets_it_by_commands_and_the_people_of_a_room_are_told() {
    let (fixture, running, gate, own) = with_old_messages();
    let endpoint = fixture.endpoint(&running);
    let (mut alice, mut bob, mut cy) = (fixture.sign_in(&running, 0), fixture.sign_in(&running, 1), fixture.sign_in(&running, 2));
    let mut kept = || {
        cy.list_rooms().unwrap();
        cy.kept_rooms().iter().map(|(room, days)| (room.clone(), *days)).collect::<Vec<_>>()
    };
    assert!(run(&mut bob, &endpoint, "server-keep").unwrap().is_err(), "a moderator is no administrator");
    let mut done = |command: &str| run(&mut alice, &endpoint, command).unwrap();

    assert_eq!(done("server-keep"), Ok("Messages on this server are kept forever, where a room has no time of its own.".into()));
    let warned = done("server-keep 90").unwrap();
    assert!(warned.starts_with("Nothing is changed yet. When messages are deleted after 90 days, 3 are too old already."), "{warned}");
    assert_eq!(kept(), []);
    let ninety = "Messages on this server are deleted after 90 days, where a room has no time of its own.";
    assert_eq!(done("server-keep 90 now"), Ok(format!("Saved. {ninety}")));
    assert_eq!(done("server-keep"), Ok(ninety.into()));
    let mut both = vec![(gate.clone(), 90), (own.clone(), 90)];
    both.sort();
    assert_eq!(kept(), both);

    assert_eq!(done(&format!("server-room {gate} keep")), Ok(format!("Messages in {gate} are deleted after 90 days, as on the whole server.")));
    // Nothing goes, so nothing is asked.
    let forever = format!("Saved. Messages in {gate} are kept forever.");
    assert_eq!(done(&format!("server-room {gate} keep forever")), Ok(forever.clone()));
    assert_eq!(done(&format!("server-room {gate} keep forever")), Ok(forever));
    assert_eq!(kept(), [(own.clone(), 90)]);
    // The room with a time of its own does not count for the server.
    let warned = done("server-keep 30").unwrap();
    assert!(warned.starts_with("Nothing is changed yet. When messages are deleted after 30 days, 1 is too old already."), "{warned}");
    let warned = done(&format!("server-room {gate} keep server")).unwrap();
    assert!(warned.starts_with("Nothing is changed yet. When messages are deleted after 90 days, 2 are too old already."), "{warned}");

    for wrong in ["server-keep 0", "server-keep server", "server-keep 36501"] {
        assert_eq!(done(wrong), Err("Give a number of days from 1 to 36500.".into()), "{wrong}");
    }
    assert!(done("server-room nowhere keep 5").unwrap_err().starts_with("There is no such room"));

    // What was there already is no change.
    assert_eq!(audited(&fixture), ["retention.set server 90".to_owned(), format!("retention.set {gate} forever")]);
    drop((alice, bob, cy));
    running.stop();
    let state = fixture.reopen();
    assert_eq!(state.rooms.keeping().server(), Period::Days(90));
    assert_eq!(state.rooms.keeping().rooms().get(&gate), Some(&Period::Forever));
}

#[test]
fn the_app_hears_it_with_the_change_and_nothing_is_changed_that_cannot_be_recorded() {
    let (fixture, running, gate, _) = with_old_messages();
    let mut alice = fixture.sign_in(&running, 0);
    let mine = alice.create_room("Mine", &[]).unwrap();
    drop(alice);
    let installed = Installed::kept_nowhere();
    let started = Worker::start_installed(fixture.endpoint(&running), fixture.devices[0].clone(), WorkerConfig::default(), installed, || {});
    let (worker, events) = started.unwrap();
    assert!(worker.sign_in(fixture.credentials(&running, 0)));
    let told = |act: AdminAct| {
        assert!(worker.send(Command::Administer(act.clone())));
        let (end, mut heard) = (Instant::now() + WAIT, None);
        loop {
            match events.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap() {
                Event::KeptRooms { offered, rooms } => heard = Some((offered, rooms.into_iter().collect::<Vec<_>>())),
                Event::Administered { act: asked, answer } => {
                    assert_eq!(asked, act);
                    return (answer, heard);
                }
                _ => {}
            }
        }
    };
    let keep = |room: &str, keep, now| AdminAct::KeepFor { room: room.to_owned(), keep, now };
    let kept = |server, room, older| Ok(Administered::Kept(Kept { server, room, older }));
    assert_eq!(told(AdminAct::Kept { room: String::new() }), (kept(Keep::Forever, Keep::AsServer, 0), Some((true, Vec::new()))));
    assert_eq!(told(keep("", Keep::Days(7), false)), (kept(Keep::Days(7), Keep::AsServer, 3), None));
    let told_so = Some((true, vec![(mine.clone(), 7)]));
    assert_eq!(told(keep("", Keep::Days(7), true)), (kept(Keep::Days(7), Keep::AsServer, 3), told_so));
    assert_eq!(told(keep(&gate, Keep::Days(200), true)), (kept(Keep::Days(7), Keep::Days(200), 0), None), "not a room of theirs");
    drop(worker);
    running.stop();

    let mut state = fixture.reopen();
    let notes = state.rooms.open_direct(CY, CY, &Accounts { store: &state.accounts, authorizer: false }, wall_ms()).unwrap();
    let direct = state.rooms.open_direct(CY, BOB, &Accounts { store: &state.accounts, authorizer: false }, wall_ms()).unwrap();
    assert_eq!(state.rooms.kept_rooms(&[direct.clone(), notes.clone()]), [(direct.clone(), 7)], "nobody's own notes go");
    let rooms = Mutex::new(state.rooms);
    let asking = |user| Asking { user, authorizer: false, organization: false, audit: None, rooms: &rooms, look: None, now_ms: wall_ms() };
    let periods = |rooms: &Mutex<DurableServer>| {
        let rooms = rooms.lock().unwrap();
        (rooms.keeping().server(), rooms.keeping().rooms().clone())
    };
    let before = periods(&rooms);
    for (room, code) in [("", 99), (&gate, 99), (&direct, 1), (&notes, 1)] {
        assert_eq!(administer(&mut state.accounts, &asking(ALICE), &keep(room, Keep::Forever, true)), Done::Refused(code), "{room}");
        assert_eq!(administer(&mut state.accounts, &asking(BOB), &keep(room, Keep::Forever, true)), Done::Refused(3), "{room}");
    }
    assert_eq!(administer(&mut state.accounts, &asking(ALICE), &keep("", Keep::AsServer, true)), Done::Refused(4));
    assert_eq!(periods(&rooms), before);
}
