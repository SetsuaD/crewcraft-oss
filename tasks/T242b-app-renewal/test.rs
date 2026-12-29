//! T242b: the app gets its device's next certificate by itself. A signed-in app whose certificate has a third of its
//! life left asks the server for the next one, saves it in place of the old one, and moves its session to a connection
//! that presents it, without the person signing in again; from then on the server lets the device in with the new one
//! only. An app whose certificate is not due asks for nothing. The app saves no certificate that is for another key or
//! that does not come from its server's root.
//! Real parts: the network server with its issuing authority, TLS, sign-in, the app's connection worker, its device
//! store and its ticket file.
//! Synthetic fixture provenance: CrewCraft's own T242 fixture, which registers each device with the account store's
//! activation transaction and a certificate from the server's own authority, dated back: TLS checks certificate dates
//! by the real clock, so a device can only be "61 days old" if its certificate says so. This includes real Argon2,
//! certificate issuance and network setup, so the case may exceed one second (testing standard F5).
#![allow(clippy::unwrap_used, clippy::panic)]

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

use crewcraft::device::StoredDevice;
use crewcraft::device_store::DeviceStore;
use crewcraft::renewal::SavedCertificate;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::Credentials;
use crewcraft::ticket_file::TicketFile;
use crewcraft::worker::{CertificateKeeper, Event, Worker, WorkerConfig};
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
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::room::Role;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t242b-{}-{nonce}", std::process::id()));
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
    clock: Arc<AtomicU64>,
    people: [Person; 2],
    /// Alice's device and Bob's.
    devices: Vec<Device>,
}

impl Fixture {
    /// A running server where Alice's device was registered 61 days ago, so two thirds of its certificate's 90 days
    /// are over, and Bob's two days ago.
    fn new() -> (Self, Running) {
        let directory = Scratch::new();
        let installed_at = wall_ms() - 61 * DAY_MS;
        let state = LabInstallation::initialize(&directory.0.join("server"), installed_at).unwrap();
        let fingerprint = state.issuer.root_fingerprint();
        let LabInstallation { ownership, issuer, mut accounts, mut rooms } = state;
        let (root_der, mut authority) = issuer.into_parts();
        let people = [Person { email: ALICE, secret: [17; 20] }, Person { email: BOB, secret: [19; 20] }];
        let phc = crewcraft_accounts::password::hash(PASSWORD).unwrap();
        let mut devices = Vec::new();
        for ((person, invitation), enrolled_at) in people.iter().zip([[1; 32], [2; 32]]).zip([installed_at, installed_at + 59 * DAY_MS]) {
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
        let fixture = Self { directory, fingerprint, root_der, clock, people, devices };
        let running = fixture.restart(FEATURES);
        (fixture, running)
    }

    fn restart(&self, features: u32) -> Running {
        start(self.reopen(), &self.clock, features)
    }

    fn endpoint(&self, running: &Running) -> ServerEndpoint {
        ServerEndpoint::new(&running.address.to_string(), "localhost", RootFingerprint::from_der(&self.root_der), &self.root_der).unwrap()
    }

    /// `person`'s device as the app saved it: the record in a device store of its own, under `PROFILE`.
    fn saved(&self, running: &Running, person: usize) -> DeviceStore {
        let device = &self.devices[person];
        let store = DeviceStore::open(&self.directory.0.join(format!("app-{person}"))).unwrap();
        let record =
            StoredDevice::with_software_key(self.endpoint(running), device.leaf.clone(), device.issuer.clone(), device.key.serialize_der()).unwrap();
        store.save(PROFILE, &record).unwrap();
        store
    }

    /// The app's connection worker for the device saved in `store`, renewing its certificate as the app does.
    fn worker(&self, store: &DeviceStore) -> (Worker, Receiver<Event>) {
        let device = store.load(PROFILE).unwrap();
        let config =
            WorkerConfig { poll_interval: Duration::from_millis(50), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
        let tickets = Box::new(TicketFile::new(store.path(PROFILE).unwrap().parent().unwrap()));
        let certificates = Box::new(SavedCertificate::new(store.clone(), PROFILE));
        Worker::start_renewing(device.endpoint().clone(), device.identity().unwrap(), config, tickets, certificates, Arc::new(|_| Ok(())), || {})
            .unwrap()
    }

    /// Sign `person` in through `worker` with a fresh code, and wait until the worker says so.
    fn sign_in(&self, running: &Running, person: usize, worker: &Worker, events: &Receiver<Event>) {
        running.advance(STEP_MS);
        let code = self.people[person].code_at(clock_now(&running.clock));
        let credentials = Credentials::new(self.people[person].email, PASSWORD, &code).unwrap();
        assert!(worker.sign_in(credentials));
        signed_in(events);
    }

    fn reopen(&self) -> LabInstallation {
        LabInstallation::open(&self.directory.0.join("server"), self.fingerprint, wall_ms()).unwrap()
    }
}

const FEATURES: u32 = FEATURE_LIST_ROOMS | FEATURE_RENEWAL;
const PROFILE: &str = "default";

/// Wait until the worker reports a signed-in session; any report that the session or the connection ended fails.
fn signed_in(events: &Receiver<Event>) {
    let deadline = Instant::now() + WAIT;
    loop {
        match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::SignedIn { .. }) => return,
            Ok(Event::SessionEnded | Event::Disconnected) => panic!("the session ended"),
            Ok(_) => {}
            Err(error) => panic!("no signed-in session: {error}"),
        }
    }
}

/// Whether the server lets `fixture`'s `person` sign in from their device with the certificate `leaf`.
fn let_in(fixture: &Fixture, running: &Running, person: usize, leaf: &[u8]) -> bool {
    let device = &fixture.devices[person];
    let identity = device.identity(&fixture.root_der, leaf, &device.issuer);
    running.advance(STEP_MS);
    let code = fixture.people[person].code_at(clock_now(&running.clock));
    let credentials = Credentials::new(fixture.people[person].email, PASSWORD, &code).unwrap();
    fixture.endpoint(running).sign_in(identity, &credentials).is_ok()
}

#[test]
fn the_app_gets_its_next_certificate_by_itself_saves_it_and_goes_on_with_it() {
    let (fixture, running) = Fixture::new();

    // Alice's certificate is due. Her app signs in, and without anything else being asked of it gets the next
    // certificate, saves it and reopens its session with it.
    let store = fixture.saved(&running, 0);
    let old = fixture.devices[0].leaf.clone();
    let due = store.load(PROFILE).unwrap().renewal_due().unwrap();
    assert!(due <= (wall_ms() / 1000) as i64, "the fixture's certificate is due");
    let (worker, events) = fixture.worker(&store);
    fixture.sign_in(&running, 0, &worker, &events);
    signed_in(&events);
    let renewed = store.load(PROFILE).unwrap();
    assert_ne!(renewed.certificate(), old.as_slice(), "the record holds a new certificate");
    assert!(renewed.renewal_due().unwrap() > due, "which runs out later");
    // The app is on a connection that presents the new certificate: the server has stopped accepting the old one.
    assert!(!let_in(&fixture, &running, 0, &old));
    assert!(let_in(&fixture, &running, 0, renewed.certificate()));
    // The record is what the next start of the app uses.
    drop(worker);
    let (again, events) = fixture.worker(&store);
    signed_in(&events);
    drop(again);

    // Bob's certificate is two days old. His app signs in and polls; the server has renewed nothing for him.
    let store = fixture.saved(&running, 1);
    let (worker, events) = fixture.worker(&store);
    fixture.sign_in(&running, 1, &worker, &events);
    let mut keeper = SavedCertificate::new(store.clone(), PROFILE);
    let due = store.load(PROFILE).unwrap().renewal_due().unwrap();
    assert!(keeper.request(due - 1).is_none() && keeper.request(due).is_some(), "a request is made from the due moment on");
    thread::sleep(Duration::from_millis(400));
    drop(worker);
    assert_eq!(store.load(PROFILE).unwrap().certificate(), fixture.devices[1].leaf.as_slice());
    assert!(let_in(&fixture, &running, 1, &fixture.devices[1].leaf));
    running.stop();
}

/// A certificate for `key` from an authority the test makes up, with that authority's own certificate.
fn from_elsewhere(key: &KeyPair) -> (Vec<u8>, Vec<u8>) {
    let authority_key = KeyPair::generate().unwrap();
    let mut authority = CertificateParams::new(Vec::<String>::new()).unwrap();
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let authority_certificate = authority.self_signed(&authority_key).unwrap();
    let leaf = CertificateParams::new(Vec::<String>::new()).unwrap().signed_by(key, &Issuer::new(authority, authority_key)).unwrap();
    (leaf.der().to_vec(), authority_certificate.der().to_vec())
}

#[test]
fn the_app_saves_no_certificate_that_is_for_another_key_or_from_another_authority() {
    let (fixture, running) = Fixture::new();
    let store = fixture.saved(&running, 0);
    let mut keeper = SavedCertificate::new(store.clone(), PROFILE);
    let (alice, bob) = (&fixture.devices[0], &fixture.devices[1]);

    assert!(keeper.renewed(bob.leaf.clone(), bob.issuer.clone()).is_none(), "the server's own certificate for another key");
    let (leaf, authority) = from_elsewhere(&alice.key);
    assert!(keeper.renewed(leaf.clone(), authority).is_none(), "this key's certificate from another authority");
    assert!(keeper.renewed(leaf, alice.issuer.clone()).is_none(), "and that one under the server's issuer's name");
    assert_eq!(store.load(PROFILE).unwrap().certificate(), alice.leaf.as_slice(), "the record is as it was");
    running.stop();
}
