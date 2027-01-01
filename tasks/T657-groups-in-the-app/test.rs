//! T657: an administrator makes groups of people in the app and changes them, with their name in the audit log; and a rule for a
//! group counts for whoever is put in it.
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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::group_commands::run;
use crewcraft::rule_commands;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft_bootstrap::Environment;
use crewcraft_client_core::administration::AdminAct;
use crewcraft_client_core::people_groups::GroupAct;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_CREATE_ROOMS, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE, FEATURE_ROOM_DETAILS};
use crewcraft_server::administration::{Administered as Done, Asking, administer};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t657-{}-{nonce}", std::process::id()));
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

#[test]
fn an_administrator_makes_a_group_changes_it_and_a_rule_is_for_it() {
    let (fixture, running) = Fixture::new(OFFERED);
    let endpoint = fixture.endpoint(&running);
    let (mut alice, mut bob, mut cy) = (fixture.sign_in(&running, 0), fixture.sign_in(&running, 1), fixture.sign_in(&running, 2));
    assert!(run(&mut bob, &endpoint, "server-groups").unwrap().is_err(), "a moderator is no administrator");
    assert_eq!(run(&mut alice, &endpoint, "server-groups").unwrap().unwrap(), "There are no groups of people.");
    assert_eq!(run(&mut alice, &endpoint, &format!("server-groups add @Leads {BOB}")).unwrap().unwrap(), format!("leads: 1 person\n{BOB}"));
    for _ in 0..2 {
        let told = run(&mut alice, &endpoint, &format!("server-groups add leads {CY}")).unwrap().unwrap();
        assert_eq!(told, format!("leads: 2 people\n{BOB}\n{CY}"));
    }
    for (wrong, says) in [
        ("server-groups add cy alice@example.org", "mentions somebody here already"),
        ("server-groups add 9to5 alice@example.org", "starts with a letter"),
        ("server-groups add leads nobody@example.org", "nobody with this address"),
        ("server-groups add leads dee@example.org", "nobody with this address"),
        ("server-groups add leads", "server-groups remove"),
    ] {
        let told = run(&mut alice, &endpoint, wrong).unwrap().unwrap_err();
        assert!(told.contains(says), "{wrong}: {told}");
    }
    assert_eq!(run(&mut alice, &endpoint, "server-groups").unwrap().unwrap(), "leads: 2 people");

    rule_commands::run(&mut alice, &endpoint, "server-rules create-rooms only leads").unwrap().unwrap();
    assert!(cy.create_room("Gate house", &[]).is_ok());
    let told = run(&mut alice, &endpoint, &format!("server-groups remove leads {CY}")).unwrap().unwrap();
    assert_eq!(told, format!("leads: 1 person\n{BOB}"));
    assert!(cy.create_room("Alone", &[]).is_err());
    let told = run(&mut alice, &endpoint, &format!("server-groups remove leads {BOB}")).unwrap().unwrap();
    assert_eq!(told, "There is no group leads: nobody is in it.");
    run(&mut alice, &endpoint, &format!("server-groups add kitchen {BOB}")).unwrap().unwrap();
    let recorded = [
        "group.add leads bob@example.org",
        "group.add leads cy@example.org",
        "rule.set create-rooms only leads",
        "group.remove leads cy@example.org",
        "group.remove leads bob@example.org",
        "group.add kitchen bob@example.org",
    ];
    assert_eq!(audited(&fixture), recorded);
    drop((alice, bob, cy));
    running.stop();

    // Nothing is changed that cannot be recorded, and only an administrator changes it.
    let mut state = fixture.reopen();
    let rooms = Mutex::new(state.rooms);
    let asking = |user| Asking { user, authorizer: false, organization: false, audit: None, rooms: &rooms, look: None, now_ms: wall_ms() };
    let put = AdminAct::Groups(GroupAct::PutIn { group: "kitchen".into(), person: CY.into() });
    let take = AdminAct::Groups(GroupAct::TakeOut { group: "kitchen".into(), person: BOB.into() });
    for act in [put, take, AdminAct::Groups(GroupAct::Read { group: None })] {
        assert_eq!(administer(&mut state.accounts, &asking(BOB), &act), Done::Refused(3));
        let unrecorded = administer(&mut state.accounts, &asking(ALICE), &act);
        assert!(unrecorded == Done::Refused(99) || matches!(act, AdminAct::Groups(GroupAct::Read { .. })), "{unrecorded:?}");
    }
    let rooms = rooms.lock().unwrap();
    assert!(rooms.groups_of(BOB) == ["kitchen"] && rooms.groups_of(CY).is_empty());
}
