//! T630 end to end: from a device they are signed in on, a person gets a link for another one, after a code of their
//! authenticator that counts once; when that device is there, their others are asked to sign in again and nobody else's.
//! Driven with the command of the command-line chat, on a running server with its real accounts.
#![allow(clippy::unwrap_used)]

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

use crewcraft::device_commands::invite;
use crewcraft::enroll_client::{EnrollmentRequest, FirstTotpCode};
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft_accounts::throttle::Throttle;
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_enroll::{EnrollmentCode, InvitationLink};
use crewcraft_proto::devices::AuthenticatorCode;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_LIST_ROOMS, FEATURE_MORE};
use crewcraft_server::audit_file::{self, Audit};
use crewcraft_server::device_code::{self, Asking, LASTS_MS};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::account_store::Activation;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t630-{}-{nonce}-{nth}", std::process::id()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "device code test".into() },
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
        // One more, for the device that is added.
        let running = start(state, now_ms, features, vec![[17; 20]]);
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

/// What the chat says to `device invite` with `code`.
fn ask(fixture: &Fixture, running: &Running, session: &mut SignedInSession, code: &str) -> Result<String, String> {
    invite(session, &fixture.endpoint(running), format!("device invite {code}").trim()).unwrap()
}

/// Whether each device still gets an answer.
fn work(sessions: &mut [&mut SignedInSession]) -> Vec<bool> {
    sessions.iter_mut().map(|session| session.list_rooms().is_ok()).collect()
}

#[test]
fn a_person_adds_a_device_with_a_code_that_counts_once_and_their_others_sign_in_again() {
    let (fixture, running) = Fixture::new(FEATURE_LIST_ROOMS | FEATURE_MORE);
    let (mut laptop, mut phone, mut tablet) =
        (fixture.sign_in(&running, LAPTOP), fixture.sign_in(&running, PHONE), fixture.sign_in(&running, TABLET));
    let code_now = |person: usize| {
        running.advance(STEP_MS);
        fixture.people[person].code_at(clock_now(&running.clock))
    };

    // Whoever finds the laptop open has no code, and one of somebody else is no help.
    assert!(ask(&fixture, &running, &mut laptop, "").unwrap_err().starts_with("Add the code your authenticator shows"));
    assert!(ask(&fixture, &running, &mut laptop, "12345").unwrap_err().contains("six digits"));
    assert!(ask(&fixture, &running, &mut laptop, &code_now(TABLET)).unwrap_err().contains("not accepted"));
    assert!(ask(&fixture, &running, &mut laptop, &code_now(LAPTOP)).is_ok(), "a wrong one slows down, for a moment");
    let used = code_now(LAPTOP);
    let said = ask(&fixture, &running, &mut laptop, &used).unwrap();
    assert!(ask(&fixture, &running, &mut laptop, &used).unwrap_err().contains("not accepted"), "each counts once");
    assert!(ask(&fixture, &running, &mut laptop, &used).unwrap_err().contains("Too many tries"));

    let link = InvitationLink::parse(said.lines().last().unwrap()).unwrap();
    assert_eq!(link.signin(), None, "the person has a password here");
    assert_eq!(work(&mut [&mut laptop, &mut phone, &mut tablet]), [true, true, true], "nothing changes before it is used");
    let new = Person { email: ALICE, secret: fixture.people[LAPTOP].secret, invitation: link.code().clone(), device: "New computer" };
    running.advance(STEP_MS);
    let key = new.enroll(&fixture.endpoint(&running), &running.clock);
    assert_eq!(work(&mut [&mut laptop, &mut phone, &mut tablet]), [false, false, true]);

    // Each of them signs in as always, and all three are there.
    let mut computer = fixture.endpoint(&running).sign_in(key, &fixture.credentials(&running, LAPTOP)).unwrap();
    fixture.sign_in(&running, LAPTOP);
    let names: Vec<_> = computer.list_devices().unwrap().into_iter().map(|device| device.name).collect();
    assert_eq!(names, ["Laptop", "Phone", "New computer"]);
    let entries = audit_file::read(&fixture._directory.0.join("server")).unwrap();
    assert_eq!(entries.iter().filter(|entry| entry.actor == ALICE && entry.action == "device.invite").count(), 2);
}

#[test]
fn a_server_without_the_feature_says_who_can_help() {
    let (fixture, running) = Fixture::new(FEATURE_LIST_ROOMS);
    let mut laptop = fixture.sign_in(&running, LAPTOP);
    assert!(ask(&fixture, &running, &mut laptop, "").unwrap_err().contains("Ask your administrator"));
    assert_eq!(invite(&mut laptop, &fixture.endpoint(&running), "device remove 1"), None);
}

#[test]
fn none_is_made_that_is_not_recorded_or_for_which_there_is_no_room() {
    let (fixture, running) = Fixture::new(FEATURE_LIST_ROOMS | FEATURE_MORE);
    running.stop();
    let folder = fixture._directory.0.join("server");
    let root = ring::digest::digest(&ring::digest::SHA256, &fixture.root_der);
    let mut state = LabInstallation::open(&folder, root.as_ref().try_into().unwrap(), wall_ms()).unwrap();
    let (throttle, audit) = (Mutex::new(Throttle::new()), Audit::open(&folder));
    // Long after the codes of the enrollments.
    let mut now_ms = wall_ms() + 20 * STEP_MS;
    let code = |now_ms| AuthenticatorCode::new(&fixture.people[LAPTOP].code_at(now_ms));
    let asking = |now_ms, audit| Asking { user: ALICE, code: code(now_ms), organization: false, audit, now_ms };
    assert_eq!(device_code::invite(&mut state.accounts, &throttle, &asking(now_ms, None)), Err(99));
    assert!(!state.accounts.invited(ALICE));

    for number in 0u8..8 {
        now_ms += STEP_MS;
        let invitation = device_code::invite(&mut state.accounts, &throttle, &asking(now_ms, Some(&audit))).unwrap();
        assert_eq!(invitation.expires_ms, now_ms + LASTS_MS);
        let bootstrap_pub = EnrollmentCode::parse(&invitation.code).unwrap().bootstrap_public_key();
        now_ms += STEP_MS;
        let activation = Activation {
            bootstrap_pub,
            first_device: None,
            device_name: "One more",
            certificate: &[number; 40],
            spki_sha256: [100 + number; 32],
            counter: now_ms / STEP_MS,
            expected_device_id: None,
        };
        state.accounts.activate(activation, now_ms).unwrap();
    }
    assert_eq!(state.accounts.own_devices(ALICE, now_ms).len(), 10);
    now_ms += STEP_MS;
    assert_eq!(device_code::invite(&mut state.accounts, &throttle, &asking(now_ms, Some(&audit))), Err(12));
}
