//! T469 end to end: a person lists their own devices, signs one out and removes one, on a running server with its real
//! accounts, and never another person's. Driven with the commands of the command-line chat.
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

use crewcraft::device_commands::run;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::EnrollmentCode;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_LIST_ROOMS, FEATURE_MORE};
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
const PASSWORD: &str = "synthetic new room password";
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";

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
        let path = std::env::temp_dir().join(format!("crewcraft-t469-{}-{nonce}-{nth}", std::process::id()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "own devices test".into() },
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
    device: &'static str,
}

impl Person {
    fn code_at(&self, now_ms: u64) -> String {
        Totp::with_defaults(self.secret.to_vec()).unwrap().generate(now_ms / 1000)
    }

    fn enroll(&self, endpoint: &ServerEndpoint, clock: &AtomicU64) -> Arc<dyn ResolvesClientCert> {
        let key = KeyPair::generate().unwrap();
        let csr = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap();
        let spki = key.subject_public_key_info();
        let request = EnrollmentRequest { device_name: self.device, csr: csr.der().as_ref(), password: PASSWORD, expected_spki: &spki };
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

/// Alice with a laptop and a phone, and Bob with a tablet.
struct Fixture {
    _directory: Scratch,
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
            Person { email: ALICE, secret: [17; 20], invitation: EnrollmentCode::from_bytes([1; 20]), device: "Laptop" },
            Person { email: BOB, secret: [19; 20], invitation: EnrollmentCode::from_bytes([2; 20]), device: "Tablet" },
            Person { email: ALICE, secret: [17; 20], invitation: EnrollmentCode::from_bytes([3; 20]), device: "Phone" },
        ];
        let mut now_ms = setup_time;
        let mut devices = Vec::new();
        // Each in a run of the server of its own: a second invitation for Alice would take the place of her first.
        for person in &people {
            let invite = Invite { email: person.email.into(), bootstrap_pub: person.invitation.bootstrap_public_key(), expires_ms: now_ms + 600_000 };
            state.accounts.issue_invite(invite, now_ms).unwrap();
            let running = start(state, now_ms, features, vec![person.secret]);
            let endpoint = ServerEndpoint::new(&running.address.to_string(), "localhost", RootFingerprint::from_der(&root_der), &root_der).unwrap();
            devices.push(person.enroll(&endpoint, &running.clock));
            running.stop();
            state = LabInstallation::open(&directory.0.join("server"), fingerprint, wall_ms()).unwrap();
            now_ms += STEP_MS;
        }
        let running = start(state, now_ms, features, Vec::new());
        (Self { _directory: directory, root_der, people, devices }, running)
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
}

const LAPTOP: usize = 0;
const TABLET: usize = 1;
const PHONE: usize = 2;

/// What the chat says to `command`.
#[track_caller]
fn say(session: &mut SignedInSession, command: &str) -> Result<String, String> {
    run(session, command).unwrap()
}

/// The person's devices by name: which one is asking, and which are signed in.
fn listed(session: &mut SignedInSession) -> Vec<(String, bool, bool)> {
    session.list_devices().unwrap().into_iter().map(|device| (device.name, device.this, device.signed_in)).collect()
}

fn row(name: &str, this: bool, signed_in: bool) -> (String, bool, bool) {
    (name.to_owned(), this, signed_in)
}

#[test]
fn a_person_signs_their_other_devices_out_and_removes_one_and_nobody_elses() {
    let (fixture, running) = Fixture::new(FEATURE_LIST_ROOMS | FEATURE_MORE);
    let mut laptop = fixture.sign_in(&running, LAPTOP);
    assert_eq!(listed(&mut laptop), [row("Laptop", true, true), row("Phone", false, false)]);
    let (mut tablet, mut phone) = (fixture.sign_in(&running, TABLET), fixture.sign_in(&running, PHONE));
    assert_eq!(listed(&mut laptop), [row("Laptop", true, true), row("Phone", false, true)]);
    assert_eq!(listed(&mut phone), [row("Laptop", false, true), row("Phone", true, true)]);
    let numbers: Vec<_> = laptop.list_devices().unwrap().into_iter().map(|device| device.number).collect();
    let bobs = tablet.list_devices().unwrap()[0].number;
    let [laptop_number, phone_number] = numbers[..] else { panic!("{numbers:?}") };

    // The phone is out at once, and in again with a password and a code.
    assert_eq!(say(&mut laptop, &format!("device sign-out {phone_number}")), Ok("1 device signed out.".into()));
    assert!(phone.list_rooms().is_err());
    assert_eq!(listed(&mut laptop)[1], row("Phone", false, false));
    assert_eq!(say(&mut laptop, &format!("device sign-out {phone_number}")), Ok("Signed out already.".into()));
    let mut phone = fixture.sign_in(&running, PHONE);
    assert_eq!(say(&mut phone, "device sign-out others"), Ok("1 device signed out.".into()));
    assert!(laptop.list_rooms().is_err());
    let mut laptop = fixture.sign_in(&running, LAPTOP);

    // Not the one in use, not one of someone else, and none that is not there.
    for (number, why) in [(laptop_number, "you are using"), (bobs, "no such device"), (99, "no such device")] {
        for what in ["sign-out", "remove"] {
            assert!(say(&mut laptop, &format!("device {what} {number}")).unwrap_err().contains(why), "{what} {number}");
        }
    }
    assert_eq!(listed(&mut tablet), [row("Tablet", true, true)]);

    // Removed: out at once, not listed, and never let in again.
    assert!(say(&mut laptop, &format!("device remove {phone_number}")).unwrap().starts_with("Removed"));
    assert!(phone.list_rooms().is_err());
    let credentials = fixture.credentials(&running, PHONE);
    assert!(fixture.endpoint(&running).sign_in(fixture.devices[PHONE].clone(), &credentials).is_err());
    assert!(say(&mut laptop, &format!("device remove {phone_number}")).unwrap_err().contains("no such device"));
    let said = say(&mut laptop, "devices").unwrap();
    assert!(said.starts_with(&format!("{laptop_number} Laptop: signed in, this device")) && !said.contains("Phone"), "{said}");

    assert!(say(&mut laptop, "device sign-out").unwrap_err().starts_with("Use devices"));
    assert_eq!(run(&mut laptop, "post hello"), None, "a command of the chat itself");
}

#[test]
fn a_server_without_the_feature_is_said_to_have_none() {
    let (fixture, running) = Fixture::new(FEATURE_LIST_ROOMS);
    let mut laptop = fixture.sign_in(&running, LAPTOP);
    assert!(say(&mut laptop, "devices").unwrap_err().contains("does not list your devices"));
}
