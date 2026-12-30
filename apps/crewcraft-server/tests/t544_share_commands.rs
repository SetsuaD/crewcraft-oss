//! T544: links to a document against a real server over TLS, by the commands of the text interface.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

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
use crewcraft::library_commands;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::share_commands;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{
    FEATURE_CREATE_ROOMS, FEATURE_DIRECT, FEATURE_FILES, FEATURE_LIST_ROOMS, FEATURE_MEMBERS, FEATURE_MORE, FEATURE_READ_STATE, FEATURE_ROOM_DETAILS,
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
        let path = std::env::temp_dir().join(format!("crewcraft-t544-{}-{nonce}", std::process::id()));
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

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

const OFFERED: u32 = FEATURE_LIST_ROOMS
    | FEATURE_CREATE_ROOMS
    | FEATURE_DIRECT
    | FEATURE_MEMBERS
    | FEATURE_ROOM_DETAILS
    | FEATURE_FILES
    | FEATURE_READ_STATE
    | FEATURE_MORE;

const SERVER: &str = "chat.example.org:7443";

#[test]
fn a_document_is_shared_by_a_link() {
    let (fixture, running) = Fixture::new(OFFERED);
    let mut alice = fixture.sign_in(&running, 0);
    let site = alice.create_room("Site", &[]).unwrap();
    let file = fixture.directory.0.join("Gates.txt");
    fs::write(&file, "north gate").unwrap();
    library_commands::run(&mut alice, &site, "library new Plans").unwrap().unwrap();
    library_commands::run(&mut alice, &site, &format!("library put {} | Plans", file.display())).unwrap().unwrap();
    let mut told = |command: &str| share_commands::run(&mut alice, SERVER, &site, command).unwrap();
    assert_eq!(told("share links Plans/Gates.txt").unwrap(), "No links.");
    let link = |said: String| said.lines().next().unwrap().to_owned();
    let made = told("share make Plans/Gates.txt").unwrap();
    assert!(made.ends_with("can open it for 7 days."), "{made}");
    let reads = link(made);
    running.advance(1000);
    let made = told("share make Plans/Gates.txt | 1 | save").unwrap();
    assert!(made.ends_with("can open it and save new versions for 1 day."), "{made}");
    let saves = link(made);
    for wrong in ["share make Plans", "share make Plans/Gates.txt | | all", "share end Plans/Gates.txt | 0", "share"] {
        assert!(told(wrong).is_err(), "{wrong}");
    }

    assert!(told("share make Plans/Gates.txt | 91").unwrap_err().contains("1 to 90 days"));

    // Bob is not in the room.
    let mut bob = fixture.sign_in(&running, 1);
    let home = bob.create_room("Home", &[]).unwrap();
    let mut bobs = |command: &str| share_commands::run(&mut bob, SERVER, &home, command).unwrap();
    let about = bobs(&format!("share open {reads}")).unwrap();
    assert!(about.starts_with("Gates.txt (10 B), version 1, alice@example.org") && about.contains("You can open it until"), "{about}");
    let into = fixture.directory.0.join("bob");
    fs::create_dir(&into).unwrap();
    bobs(&format!("share get {reads} | {}", into.display())).unwrap();
    assert_eq!(fs::read_to_string(into.join("Gates.txt")).unwrap(), "north gate");
    fs::write(into.join("Gates.txt"), "south gate").unwrap();
    let mine = into.join("Gates.txt");
    // He hears so before anything is sent.
    assert!(bobs(&format!("share save {reads} | {}", into.join("none.txt").display())).unwrap_err().contains("not save it"));
    assert_eq!(bobs(&format!("share save {saves} | {}", mine.display())).unwrap(), "Gates.txt has version 2.");
    let elsewhere = saves.replace("chat.example.org", "other.example.org");
    assert!(bobs(&format!("share open {elsewhere}")).unwrap_err().contains("another server"));

    let mut told = |command: &str| share_commands::run(&mut alice, SERVER, &site, command).unwrap();
    let links = told("share links Plans/Gates.txt").unwrap();
    assert!(links.starts_with("1: open and save") && links.contains(&reads), "{links}");
    assert_eq!(links.matches("opened by bob@example.org").count(), 2, "{links}");
    told("share end Plans/Gates.txt | 1").unwrap();
    assert!(told("share links Plans/Gates.txt").unwrap().starts_with("1: open, until"));
    assert!(share_commands::run(&mut bob, SERVER, &home, &format!("share open {saves}")).unwrap().unwrap_err().contains("not any more"));
    let audit = fs::read_to_string(fixture.directory.0.join("server").join(crewcraft_server::audit_file::AUDIT_FILE)).unwrap();
    for what in ["link.make", "link.open", "link.save", "link.end"] {
        assert!(audit.contains(what), "{what}");
    }
    assert!(!audit.contains(reads.rsplit('=').next().unwrap()), "a link is for whom it was given to");
    drop((alice, bob));
    running.stop();
}
