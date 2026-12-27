//! T242: a signed-in device gets a new certificate for the key it already has, before the one it holds runs out. The
//! device is still let in with the one it asked with until it connects with the new one, and with that one alone from
//! then on; the session it asked in goes on; the server refuses a request for any other key and a second one on the
//! same day; a restart keeps it; the new certificate outlives the old one; revoking the device ends it too. Real
//! parts: the network server with its issuing authority, TLS with the device's own key, sign-in and the client
//! session.
//! Synthetic fixture provenance: CrewCraft's own T346 fixture, which registers a device with the account store's
//! activation transaction and a certificate from the server's own authority. Here both devices are registered that
//! way, dated two days back: a certificate is renewed only once it is a day old, and TLS checks certificate dates by
//! the real clock, so the server cannot simply be told that a day has passed. This includes real Argon2, certificate
//! issuance and network setup, so the case may exceed one second (testing standard F5).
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

use crewcraft::chat_session::ChatError;
use crewcraft::lab_client::LabError;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::Claims;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_LIST_ROOMS, FEATURE_RENEWAL};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::room::Role;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use rcgen::{CertificateParams, KeyPair};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const PASSWORD: &str = "synthetic room settings password";
const ALICE: &str = "alice@example.org";
const BOB: &str = "bob@example.org";

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

/// The server's time: what the test set it to.
fn clock_now(clock: &AtomicU64) -> u64 {
    clock.load(Ordering::SeqCst)
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("crewcraft-t242-{}-{nonce}", std::process::id()));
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
        self.clock.fetch_add(milliseconds, Ordering::SeqCst);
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

fn start(state: LabInstallation, clock: &Arc<AtomicU64>, features: u32) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "renewal test".into() },
    };
    let clock = clock.clone();
    let server_clock = clock.clone();
    // The server's own certificate starts when it is bound, and clients check it by the real clock.
    let set = clock.swap(wall_ms(), Ordering::SeqCst);
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap();
    let address = server.local_addr().unwrap();
    clock.store(set, Ordering::SeqCst);
    let environment = TestEnvironment { clock: clock.clone(), secrets: VecDeque::new() };
    let stop = Arc::new(AtomicBool::new(false));
    let shutdown = stop.clone();
    let thread = thread::spawn(move || server.serve(&shutdown, |accounts, issuer| Ok(bootstrap_handler(accounts, issuer, environment))));
    Running { address, clock, stop, thread: Some(thread) }
}

struct Person {
    email: &'static str,
    secret: [u8; 20],
}

impl Person {
    fn totp(&self) -> Totp {
        Totp::with_defaults(self.secret.to_vec()).unwrap()
    }

    fn code_at(&self, now_ms: u64) -> String {
        self.totp().generate(now_ms / 1000)
    }
}

/// An enrolled device: its key, and the certificate it holds with its issuer's.
struct Device {
    key: KeyPair,
    leaf: Vec<u8>,
    issuer: Vec<u8>,
}

impl Device {
    /// A certificate request signed with this device's key.
    fn request(&self) -> Vec<u8> {
        CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&self.key).unwrap().der().to_vec()
    }

    /// The TLS identity of this device's key with the certificate `leaf`.
    fn identity(&self, root_der: &[u8], leaf: &[u8], issuer: &[u8]) -> Arc<dyn ResolvesClientCert> {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(root_der.to_vec())).unwrap();
        let chain = vec![CertificateDer::from(leaf.to_vec()), CertificateDer::from(issuer.to_vec())];
        let identity = (chain, PrivatePkcs8KeyDer::from(self.key.serialize_der()).into());
        client_config(roots, Some(identity)).unwrap().client_auth_cert_resolver.clone()
    }
}

struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
    room: String,
    clock: Arc<AtomicU64>,
    enrolled_at: u64,
    people: [Person; 2],
    /// Alice's device and Bob's.
    devices: Vec<Device>,
}

impl Fixture {
    /// A running server where Alice's and Bob's devices were registered two days ago.
    fn new() -> (Self, Running) {
        let directory = Scratch::new();
        let enrolled_at = wall_ms() - 2 * DAY_MS;
        let state = LabInstallation::initialize(&directory.0.join("server"), enrolled_at).unwrap();
        let fingerprint = state.issuer.root_fingerprint();
        let LabInstallation { ownership, issuer, mut accounts, mut rooms } = state;
        let (root_der, mut authority) = issuer.into_parts();
        let people = [Person { email: ALICE, secret: [17; 20] }, Person { email: BOB, secret: [19; 20] }];
        let phc = crewcraft_accounts::password::hash(PASSWORD).unwrap();
        let mut devices = Vec::new();
        for (person, invitation) in people.iter().zip([[1; 32], [2; 32]]) {
            let invite = Invite { email: person.email.into(), bootstrap_pub: invitation, expires_ms: enrolled_at + 600_000 };
            accounts.issue_invite(invite, enrolled_at).unwrap();
            let (email, device_id) = accounts.preview_activation(&invitation, enrolled_at).unwrap();
            let key = KeyPair::generate().unwrap();
            let request = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap();
            let mut issued = authority.issue_device(request.der(), &Claims { person: &email, device_id }, enrolled_at).unwrap();
            let counter = person.totp().verify(&person.code_at(enrolled_at), enrolled_at / 1000, 0, None).unwrap();
            let activation = Activation {
                bootstrap_pub: invitation,
                device_name: "Laptop",
                certificate: &issued.certificate,
                spki_sha256: issued.key_id,
                counter,
                first_device: Some(FirstDevice { password_phc: Some(&phc), totp_secret: &person.secret }),
                expected_device_id: Some(device_id),
            };
            accounts.activate(activation, enrolled_at).unwrap();
            devices.push(Device { key, leaf: issued.certificate, issuer: issued.chain.swap_remove(1) });
        }
        let room = rooms.create_room(ALICE, "Project").unwrap();
        rooms.add_member(&room, ALICE, BOB, Role::Member).unwrap();
        drop((authority, accounts, rooms, ownership));
        let clock = Arc::new(AtomicU64::new(wall_ms()));
        let fixture = Self { directory, fingerprint, root_der, room, clock, enrolled_at, people, devices };
        let running = fixture.restart(FEATURES);
        (fixture, running)
    }

    fn restart(&self, features: u32) -> Running {
        start(self.reopen(), &self.clock, features)
    }

    fn endpoint(&self, running: &Running) -> ServerEndpoint {
        ServerEndpoint::new(&running.address.to_string(), "localhost", RootFingerprint::from_der(&self.root_der), &self.root_der).unwrap()
    }

    /// Sign `person` in from their device, holding the certificate `leaf`.
    fn sign_in_with(&self, running: &Running, person: usize, leaf: &[u8]) -> Result<SignedInSession, LabError> {
        running.advance(STEP_MS);
        let code = self.people[person].code_at(clock_now(&running.clock));
        let credentials = Credentials::new(self.people[person].email, PASSWORD, &code).unwrap();
        let device = &self.devices[person];
        self.endpoint(running).sign_in(device.identity(&self.root_der, leaf, &device.issuer), &credentials)
    }

    /// Sign `person` in from their device with the certificate it was enrolled with.
    fn sign_in(&self, running: &Running, person: usize) -> SignedInSession {
        self.sign_in_with(running, person, &self.devices[person].leaf).unwrap()
    }

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

const FEATURES: u32 = FEATURE_LIST_ROOMS | FEATURE_RENEWAL;

fn refused(result: Result<Option<(crewcraft_proto::renewal::Renewed, u64)>, LabError>) -> bool {
    matches!(result, Err(LabError::Chat(ChatError::Rejected(E_NOT_ALLOWED))))
}

#[test]
fn a_device_renews_its_certificate_and_from_its_first_connection_with_it_only_the_new_one_lets_it_in() {
    let (fixture, running) = Fixture::new();
    let room = &fixture.room;
    let (alice_device, bob_device) = (&fixture.devices[0], &fixture.devices[1]);
    let mut alice = fixture.sign_in(&running, 0);
    assert!(alice.renewal_offered());

    // Bob asks with requests that are not for his own device's key: a key he just made, Alice's key, and no request
    // at all. None gets a certificate, and his session goes on.
    let mut bob = fixture.sign_in(&running, 1);
    let stranger = Device { key: KeyPair::generate().unwrap(), leaf: Vec::new(), issuer: Vec::new() };
    for request in [stranger.request(), alice_device.request(), vec![0x30, 0x03, 1, 2, 3]] {
        assert!(refused(bob.renew_certificate(&request)), "a request for another key was not refused");
    }
    bob.post(room, "still here").unwrap();

    // Alice renews. The new certificate is for the same device and lasts longer than the one she holds.
    let (renewed, not_after) = alice.renew_certificate(&alice_device.request()).unwrap().unwrap();
    assert_ne!(renewed.certificate, alice_device.leaf);
    assert_eq!(renewed.issuer_certificate, alice_device.issuer);
    assert!(not_after * 1000 > clock_now(&running.clock) + 80 * DAY_MS, "the new certificate does not last");
    // The session she asked in goes on, and a second request on the same day is refused.
    alice.post(room, "after renewal").unwrap();
    assert!(refused(alice.renew_certificate(&alice_device.request())), "a second certificate on the same day");
    drop(alice);

    // Until the device connects with the new certificate the old one still lets it in: had the answer been lost, the
    // device would not be locked out.
    fixture.sign_in_with(&running, 0, &alice_device.leaf).unwrap().post(room, "with the old certificate").unwrap();
    // The device connects with the new one. From then on the old one is no good: a device has one certificate.
    let mut with_new = fixture.sign_in_with(&running, 0, &renewed.certificate).unwrap();
    with_new.post(room, "with the new certificate").unwrap();
    assert!(fixture.sign_in_with(&running, 0, &alice_device.leaf).is_err(), "the replaced certificate still let the device in");
    drop((with_new, bob));

    // A restart keeps it. This server no longer offers renewal, and a client then does not ask.
    running.stop();
    let running = fixture.restart(FEATURE_LIST_ROOMS);
    let mut with_new = fixture.sign_in_with(&running, 0, &renewed.certificate).unwrap();
    assert!(!with_new.renewal_offered());
    assert_eq!(with_new.renew_certificate(&alice_device.request()).unwrap(), None);
    with_new.post(room, "after the restart").unwrap();
    assert!(fixture.sign_in_with(&running, 0, &alice_device.leaf).is_err(), "the replaced certificate came back with the restart");
    drop(with_new);

    // The certificates the devices were registered with run out 90 days after that day. Alice's renewed one, two days
    // younger, still lets her in.
    fixture.clock.store(fixture.enrolled_at + 90 * DAY_MS + 3_600_000, Ordering::SeqCst);
    fixture.sign_in_with(&running, 0, &renewed.certificate).unwrap().post(room, "after the old certificate ran out").unwrap();
    assert!(fixture.sign_in_with(&running, 1, &bob_device.leaf).is_err(), "Bob never renewed, and his certificate ran out too");
    running.stop();

    // Revoking the device ends the renewed certificate as well.
    let mut state = fixture.reopen();
    let device_id = state.accounts.devices_of(ALICE)[0].id;
    assert!(state.accounts.revoke_device(ALICE, device_id).unwrap());
    drop(state);
    let running = fixture.restart(FEATURES);
    assert!(fixture.sign_in_with(&running, 0, &renewed.certificate).is_err(), "a revoked device was let in");
}
