//! T413a: a signed-in app says what it runs on and which version it is, and learns from the server whether a newer one
//! exists, whether its own may still be used and where to get the newer one. The server's operator says so in
//! `apps.toml`, which counts at once; a damaged one stops a server from starting but not one that is running.
//! Real parts: the network server with its data directory, TLS with the device's own key, sign-in and the client
//! session.
//! Synthetic fixture provenance: CrewCraft's own T242 fixture, with one device registered now. This includes real
//! Argon2, certificate issuance and network setup, so the case may exceed one second (testing standard F5).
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

use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::signed_in::{Credentials, SignedInSession};
use crewcraft_bootstrap::Environment;
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::Claims;
use crewcraft_proto::app_update::Offer;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_APP_UPDATE, FEATURE_LIST_ROOMS};
use crewcraft_server::app_releases::{APPS_FILE, AppReleases, parse};
use crewcraft_server::lab_bootstrap::bootstrap_handler;
use crewcraft_server::lab_installation::LabInstallation;
use crewcraft_server::lab_runtime::LabRuntime;
use crewcraft_server::lab_server::{LabOptions, Timeouts};
use crewcraft_server_core::account_store::{Activation, FirstDevice};
use crewcraft_server_core::invites::Invite;
use crewcraft_tls::client_config;
use crewcraft_totp::Totp;
use rcgen::{CertificateParams, KeyPair};
use rustls::RootCertStore;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const PASSWORD: &str = "synthetic room settings password";
const ALICE: &str = "alice@example.org";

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
        let path = std::env::temp_dir().join(format!("crewcraft-t413a-{}-{nonce}", std::process::id()));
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

fn start(state: LabInstallation, apps: AppReleases, clock: &Arc<AtomicU64>, features: u32) -> Running {
    let options = LabOptions {
        address: "127.0.0.1:0".parse().unwrap(),
        capacity: NonZeroUsize::new(8).unwrap(),
        timeouts: Timeouts { handshake: WAIT, sign_in: WAIT, signed_in_frame: WAIT, bootstrap: WAIT },
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "app update test".into() },
    };
    let clock = clock.clone();
    let server_clock = clock.clone();
    // The server's own certificate starts when it is bound, and clients check it by the real clock.
    let set = clock.swap(wall_ms(), Ordering::SeqCst);
    let server = LabRuntime::bind(state, options, move || clock_now(&server_clock)).unwrap().with_apps(apps);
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
    /// This device's TLS identity.
    fn identity(&self, root_der: &[u8]) -> Arc<dyn ResolvesClientCert> {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(root_der.to_vec())).unwrap();
        let chain = vec![CertificateDer::from(self.leaf.clone()), CertificateDer::from(self.issuer.clone())];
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
    person: Person,
    device: Device,
}

impl Fixture {
    /// A server where Alice's device is registered, not running yet.
    fn new() -> Self {
        let directory = Scratch::new();
        let now = wall_ms();
        let state = LabInstallation::initialize(&directory.0.join("server"), now).unwrap();
        let fingerprint = state.issuer.root_fingerprint();
        let LabInstallation { ownership, issuer, mut accounts, mut rooms } = state;
        let (root_der, mut authority) = issuer.into_parts();
        let person = Person { email: ALICE, secret: [17; 20] };
        let phc = crewcraft_accounts::password::hash(PASSWORD).unwrap();
        let invitation = [1; 32];
        accounts.issue_invite(Invite { email: ALICE.into(), bootstrap_pub: invitation, expires_ms: now + 600_000 }, now).unwrap();
        let (email, device_id) = accounts.preview_activation(&invitation, now).unwrap();
        let key = KeyPair::generate().unwrap();
        let request = CertificateParams::new(Vec::<String>::new()).unwrap().serialize_request(&key).unwrap();
        let mut issued = authority.issue_device(request.der(), &Claims { person: &email, device_id }, now).unwrap();
        let counter = person.totp().verify(&person.code_at(now), now / 1000, 0, None).unwrap();
        let activation = Activation {
            bootstrap_pub: invitation,
            device_name: "Laptop",
            certificate: &issued.certificate,
            spki_sha256: issued.key_id,
            counter,
            first_device: Some(FirstDevice { password_phc: Some(&phc), totp_secret: &person.secret }),
            expected_device_id: Some(device_id),
        };
        accounts.activate(activation, now).unwrap();
        let device = Device { key, leaf: issued.certificate, issuer: issued.chain.swap_remove(1) };
        let room = rooms.create_room(ALICE, "Project").unwrap();
        drop((authority, accounts, rooms, ownership));
        Self { directory, fingerprint, root_der, room, clock: Arc::new(AtomicU64::new(wall_ms())), person, device }
    }

    fn data(&self) -> PathBuf {
        self.directory.0.join("server")
    }

    /// Put `text` in the server's `apps.toml`, in place of what it said.
    fn write_apps(&self, text: &str) {
        fs::write(self.data().join(APPS_FILE), text).unwrap();
    }

    fn run(&self, features: u32) -> Running {
        let state = LabInstallation::open(&self.data(), self.fingerprint, wall_ms()).unwrap();
        start(state, AppReleases::open(&self.data()).unwrap(), &self.clock, features)
    }

    fn sign_in(&self, running: &Running) -> SignedInSession {
        running.advance(STEP_MS);
        let code = self.person.code_at(clock_now(&running.clock));
        let credentials = Credentials::new(self.person.email, PASSWORD, &code).unwrap();
        let fingerprint = RootFingerprint::from_der(&self.root_der);
        let endpoint = ServerEndpoint::new(&running.address.to_string(), "localhost", fingerprint, &self.root_der).unwrap();
        endpoint.sign_in(self.device.identity(&self.root_der), &credentials).unwrap()
    }
}

const FEATURES: u32 = FEATURE_LIST_ROOMS | FEATURE_APP_UPDATE;
const LINK: &str = "https://example.org/crewcraft";

fn told(session: &mut SignedInSession, platform: &str, version: &str) -> Option<Offer> {
    session.app_update(platform, version).unwrap()
}

#[test]
fn a_signed_in_app_learns_of_a_newer_version_and_whether_it_must_have_it_without_a_restart() {
    let fixture = Fixture::new();
    // Without the file, nobody is told anything.
    let running = fixture.run(FEATURES);
    let mut alice = fixture.sign_in(&running);
    assert_eq!(told(&mut alice, "windows", "2026.12.1"), None);

    // The file appears while the server runs: the same session is told now.
    fixture.write_apps(&format!("[windows]\nnewest = \"2026.12.26\"\nrequired = \"2026.12.9\"\nget = \"{LINK}\"\n\n[ios]\nnewest = \"2.0.0\"\n"));
    let offer = |required| Some(Offer { required, newest: "2026.12.26".into(), link: LINK.into() });
    // Older than the oldest accepted one: day 1 before day 9, and by number, not by letter, day 9 before day 10.
    assert_eq!(told(&mut alice, "windows", "2026.12.1"), offer(true));
    assert_eq!(told(&mut alice, "windows", "2026.12.10"), offer(false));
    // Exactly the oldest accepted version may be used.
    assert_eq!(told(&mut alice, "windows", "2026.12.9"), offer(false));
    // The newest, one newer than that, another platform, and a version nobody can read.
    for (platform, version) in [("windows", "2026.12.26"), ("windows", "2027.1.1"), ("macos", "2026.12.1"), ("windows", "today")] {
        assert_eq!(told(&mut alice, platform, version), None, "{platform} {version}");
    }
    // A platform with no oldest version and no link.
    assert_eq!(told(&mut alice, "ios", "1.0.0"), Some(Offer { required: false, newest: "2.0.0".into(), link: String::new() }));

    // A damaged file changes nothing for the people using the server, and the session goes on.
    fixture.write_apps("[windows]\nnewest = \"soon\"\n");
    assert_eq!(told(&mut alice, "windows", "2026.12.1"), offer(true));
    // Nor does one that is not text.
    fs::write(fixture.data().join(APPS_FILE), [0xff, 0xfe, 0]).unwrap();
    assert_eq!(told(&mut alice, "windows", "2026.12.1"), offer(true));
    // Taking the file away takes the requirement away.
    fs::remove_file(fixture.data().join(APPS_FILE)).unwrap();
    assert_eq!(told(&mut alice, "windows", "2026.12.1"), None);
    alice.post(&fixture.room, "still here").unwrap();
    drop(alice);
    running.stop();

    // A server that does not know the question is not asked it.
    fixture.write_apps("[windows]\nnewest = \"2026.12.26\"\n");
    let running = fixture.run(FEATURE_LIST_ROOMS);
    let mut alice = fixture.sign_in(&running);
    assert_eq!(told(&mut alice, "windows", "2026.12.1"), None);
    alice.post(&fixture.room, "still here").unwrap();
    drop(alice);
    running.stop();
}

#[test]
fn a_server_does_not_start_with_an_apps_file_that_does_not_check_out() {
    let directory = Scratch::new();
    fs::write(directory.0.join(APPS_FILE), "[windows]\nnewest = \"2026.12.26\"\n").unwrap();
    assert!(AppReleases::open(&directory.0).is_ok());
    fs::write(directory.0.join(APPS_FILE), "[windows]\nnewst = \"2026.12.26\"\n").unwrap();
    let refused = AppReleases::open(&directory.0).err().map(|error| error.to_string()).unwrap_or_default();
    assert!(refused.contains(APPS_FILE) && refused.contains("newst"), "{refused}");
}

#[test]
fn a_file_that_would_lock_everyone_out_or_lead_somewhere_unsafe_is_refused() {
    let refused = |text: &str| assert!(parse(text).is_err(), "taken: {text}");
    // Nobody could use the app: the oldest accepted version is one that does not exist yet.
    refused("[windows]\nnewest = \"2026.12.26\"\nrequired = \"2026.12.27\"\n");
    assert!(parse("[windows]\nnewest = \"2026.12.26\"\nrequired = \"2026.12.26\"\n").is_ok());
    // The link opens in the person's browser, so it is https and nothing else.
    for link in ["http://example.org/app", "file:///etc/passwd", "ms-settings:privacy", "https://example.org/a b", ""] {
        refused(&format!("[linux]\nnewest = \"1.0.0\"\nget = \"{link}\"\n"));
    }
    refused("[linux]\nrequired = \"1.0.0\"\n");
    refused("[linux]\nnewest = \"2026.12\"\n");
    // Leading zeros are another version to some stores, and none to others.
    refused("[linux]\nnewest = \"2026.01.02\"\n");
    refused("[solaris]\nnewest = \"1.0.0\"\n");
    refused("[linux]\nnewest = \"1.0.0\"\nurl = \"https://example.org\"\n");
}
