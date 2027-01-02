//! T541 end to end: the command-line chat keeps files in the library of a room, in folders and with versions.
#![allow(clippy::unwrap_used)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{
    FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_MORE, FEATURE_READ_STATE, FEATURE_ROOM_DETAILS,
};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t541-{}-{nonce}", std::process::id()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "library test".into() },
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

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

const OFFERED: u32 = FEATURE_LIST_ROOMS | FEATURE_CREATE_ROOMS | FEATURE_DIRECT | FEATURE_ROOM_DETAILS | FEATURE_MORE;

#[test]
fn a_library_is_filled_read_and_put_in_order_from_the_command_line() {
    let (fixture, running) = Fixture::new(OFFERED | FEATURE_FILES | FEATURE_READ_STATE);
    let mut alice = fixture.sign_in(&running, 0);
    let room = alice.create_room("Plans", &[BOB.to_owned()]).unwrap();
    let mut bob = fixture.sign_in(&running, 1);
    let run = |session: &mut SignedInSession, command: &str| crewcraft::library_commands::run(session, &room, command).unwrap();
    let plan = fixture.directory.0.join("the plan.txt");
    let folder = fixture.directory.0.join("in");
    fs::create_dir(&folder).unwrap();
    let put = format!("library put {} | site/north", plan.display());

    assert_eq!(run(&mut bob, "library").unwrap(), "Nothing is in it.");
    run(&mut alice, "library new Site").unwrap();
    run(&mut alice, "library new site/North/").unwrap();
    fs::write(&plan, "north gate").unwrap();
    assert_eq!(run(&mut alice, &put).unwrap(), "the plan.txt is in the library.");
    fs::write(&plan, "both gates").unwrap();
    assert_eq!(run(&mut bob, &put).unwrap(), "the plan.txt has version 2.");
    assert_eq!(run(&mut alice, "library list Site").unwrap(), "North/");
    let listed = run(&mut alice, "library list Site / North").unwrap();
    assert!(listed.starts_with(&format!("the plan.txt (10 B), version 2, {BOB}, ")) && listed.lines().count() == 1, "{listed}");
    let versions = run(&mut alice, "library versions site/north/THE PLAN.txt").unwrap();
    let versions: Vec<_> = versions.lines().collect();
    assert!(versions.len() == 2 && versions[0].starts_with("2: 10 B, bob") && versions[1].starts_with("1: 10 B, alice"), "{versions:?}");

    // Any version, beside what is in that folder already.
    let get = format!("library get site/north/the plan.txt | {}", folder.display());
    run(&mut bob, &get).unwrap();
    run(&mut bob, &format!("{get} | 1")).unwrap();
    assert_eq!(fs::read_to_string(folder.join("the plan.txt")).unwrap(), "both gates");
    assert_eq!(fs::read_to_string(folder.join("the plan (2).txt")).unwrap(), "north gate");
    run(&mut bob, "library again site/north/the plan.txt | 1").unwrap();
    assert!(run(&mut alice, "library versions site/north/the plan.txt").unwrap().starts_with("3: "));

    run(&mut alice, "library rename site/north/the plan.txt | Gates.txt").unwrap();
    run(&mut alice, "library move site/north/gates.txt |").unwrap();
    assert!(run(&mut alice, "library").unwrap().starts_with("Site/\nGates.txt "));
    run(&mut bob, "library copy gates.txt | site").unwrap();
    let copy = run(&mut alice, "library list site").unwrap();
    assert!(copy.contains(&format!("Gates.txt (10 B), version 1, {BOB}, ")), "{copy}");
    run(&mut alice, "library delete site/gates.txt").unwrap();
    run(&mut alice, "library move gates.txt | site").unwrap();
    assert!(run(&mut alice, "library delete Site").unwrap().starts_with("Deleted. "));
    let bin = run(&mut bob, "library bin").unwrap();
    assert!(bin.contains(&format!(": Site/, deleted by {ALICE}, ")), "{bin}");
    run(&mut bob, &format!("library restore {}", bin.split_once(':').unwrap().0)).unwrap();
    let bin = run(&mut bob, "library bin").unwrap();
    assert!(bin.contains(": Gates.txt, deleted by ") && bin.lines().count() == 1, "{bin}");
    assert!(run(&mut alice, "library list site").unwrap().starts_with("North/\nGates.txt "));

    for (command, why) in [
        ("library new site", "The folder has something with that name."),
        ("library list nowhere", "There is no nowhere there."),
        ("library list site/gates.txt", "Gates.txt is not a folder."),
        ("library versions site", "Site is a folder."),
        ("library copy site | ", "Site is a folder."),
        ("library get site/gates.txt | | 9", "There is no version 9."),
        ("library move site | site/north", "A folder cannot be put there"),
        ("library rename site", "Use library "),
        ("library sort", "Use library "),
    ] {
        let refused = run(&mut bob, command).unwrap_err();
        assert!(refused.starts_with(why), "{command}: {refused}");
    }
    let mut cy = fixture.sign_in(&running, 2);
    assert_eq!(run(&mut cy, "library").unwrap_err(), "You are not in this room.");
    assert!(crewcraft::library_commands::run(&mut cy, &room, "sync").is_none());
    drop((alice, bob, cy));
    running.stop();
}
