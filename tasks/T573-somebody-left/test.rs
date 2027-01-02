//! T573: an administrator ends the place of somebody who left: told first what it means for the rooms, then done, with the
//! administrator's name in the audit log.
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
        let path = std::env::temp_dir().join(format!("crewcraft-t573-{}-{nonce}", std::process::id()));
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
fn somebody_who_left_is_taken_out_once_it_was_said_what_that_means() {
    let (fixture, running) = Fixture::new(OFFERED);
    let endpoint = fixture.endpoint(&running);
    let (mut alice, mut cy) = (fixture.sign_in(&running, 0), fixture.sign_in(&running, 2));
    cy.create_room("Gate", &[ALICE.to_owned(), BOB.to_owned()]).unwrap();
    cy.create_room("Alone", &[]).unwrap();
    let mut done = |command: &str| run(&mut alice, &endpoint, &format!("server-person {command}")).unwrap();

    let what = |owner: &str| {
        format!(
            "Devices that stop working: 1. Rooms they are taken out of: 1.\nDirect messages and archives, which stay as they are: 0.\n\
             New owner of Gate: {owner}.\nStill theirs, because nobody else there can become the owner: Alone."
        )
    };
    let nothing = "Nothing is changed yet. This is what would be so:";
    assert_eq!(done(&format!("left-dry-run {CY}")), Ok(format!("{nothing}\n{}", what(ALICE))));
    assert_eq!(done(&format!("left-dry-run {CY} Bob@Example.org")), Ok(format!("{nothing}\n{}", what(BOB))));
    for nobody in [CY, DEE, "zed@example.org"] {
        assert!(done(&format!("left {CY} {nobody}")).unwrap_err().starts_with("This colleague cannot take over."), "{nobody}");
    }
    for who in [ALICE, BOB] {
        assert!(done(&format!("left {who}")).unwrap_err().starts_with("That is not allowed."), "{who}");
    }
    assert_eq!(done("left zed@example.org"), Err("There is nobody with this address.".into()));
    assert_eq!(cy.list_rooms().unwrap().unwrap().len(), 2);
    assert!(audited(&fixture).is_empty(), "nothing was changed");

    assert_eq!(done(&format!("left {CY} {BOB}")), Ok(format!("Done.\n{}", what(BOB))));
    assert!(cy.list_rooms().is_err(), "they are out at once");
    // Again, because of the room that is still theirs: there is nothing to do, and nothing to record.
    assert!(done(&format!("left {CY}")).unwrap().contains("stop working: 0. Rooms they are taken out of: 0."));
    // Somebody who never came: their invitation is withdrawn.
    assert!(done(&format!("left {DEE}")).is_ok());
    assert_eq!(done(&format!("left {DEE}")), Err("There is nobody with this address.".into()));
    assert_eq!(audited(&fixture), [format!("person.reset {CY}"), format!("person.left {CY} 1"), format!("person.reset {DEE}")]);
    drop((alice, cy));
    running.stop();

    let state = fixture.reopen();
    let members = |room: &str| state.rooms.server().room(room).unwrap().members();
    assert_eq!(members("gate"), [(ALICE.to_owned(), Role::Member), (BOB.to_owned(), Role::Owner)]);
    assert_eq!(members("alone"), [(CY.to_owned(), Role::Owner)]);
    assert!(!state.accounts.knows(CY) && !state.accounts.invited(DEE));
}

#[test]
fn the_app_is_told_and_nothing_is_done_that_cannot_be_recorded() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut cy = fixture.sign_in(&running, 2);
    let gate = cy.create_room("Gate", &[BOB.to_owned()]).unwrap();
    drop(cy);
    let installed = Installed::kept_nowhere();
    let started = Worker::start_installed(fixture.endpoint(&running), fixture.devices[0].clone(), WorkerConfig::default(), installed, || {});
    let (worker, events) = started.unwrap();
    assert!(worker.sign_in(fixture.credentials(&running, 0)));
    let leaves = |successor: &str, now| AdminAct::Leaves { person: CY.into(), successor: successor.into(), now };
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
    let Ok(Administered::Farewell(farewell)) = told(leaves("", false)) else { panic!() };
    assert_eq!((farewell.rooms, farewell.handed), (1, vec![("Gate".to_owned(), BOB.to_owned())]));
    assert_eq!(told(leaves(DEE, true)).unwrap_err(), "This colleague cannot take over. It must be somebody else, who signs in here.");
    drop(worker);
    running.stop();

    let mut state = fixture.reopen();
    let rooms = Mutex::new(state.rooms);
    let asking = Asking { user: ALICE, authorizer: false, organization: false, audit: None, rooms: &rooms, look: None, now_ms: wall_ms() };
    assert_eq!(administer(&mut state.accounts, &asking, &leaves("", true)), Done::Refused(99));
    assert!(state.accounts.knows(CY));
    assert_eq!(rooms.lock().unwrap().server().room(&gate).unwrap().role(CY), Some(Role::Owner));
}
