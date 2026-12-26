//! T242d: the app says beforehand that this device's access runs out. Signed out, it says so in the certificate's last two
//! weeks, and signing in renews the certificate and ends the message. When the server renews none, the message says that
//! it did not work; when the certificate ran out, that a new invitation is needed. Real parts: the network server with
//! its issuing authority, TLS, sign-in, the app's controller and connection worker, and its device store.
//! Synthetic fixture provenance: CrewCraft's own T413b fixture, which registers the device with the account store's
//! activation transaction and a certificate from the server's own authority, dated back as in T242b. This includes real
//! Argon2, certificate issuance and network setup, so the case may exceed one second (testing standard F5).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crewcraft::app::{Controller, PLAIN_RECORD_SETTING};
use crewcraft::device::StoredDevice;
use crewcraft::device_store::DeviceStore;
use crewcraft::key_vault::MemoryVault;
use crewcraft::renewal::access_ends;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::worker::WorkerConfig;
use crewcraft_bootstrap::Environment;
use crewcraft_desktop_ui::{AccessEnds, Action, Update};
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
use crewcraft_totp::Totp;
use rcgen::{CertificateParams, KeyPair};
use zeroize::Zeroizing;

const WAIT: Duration = Duration::from_secs(10);
const STEP_MS: u64 = 30_000;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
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
        let path = std::env::temp_dir().join(format!("crewcraft-t242d-{}-{nonce}", std::process::id()));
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
        protocol: ServerSide { min_version: 1, max_version: 1, features, name: "access test".into() },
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

struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
    clock: Arc<AtomicU64>,
    person: Person,
    device: Device,
}

impl Fixture {
    /// A server where Alice's device was registered `days` days ago, not running yet.
    fn new(days: u64) -> Self {
        let directory = Scratch::new();
        let now = wall_ms() - days * DAY_MS;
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
        rooms.create_room(ALICE, "Project").unwrap();
        drop((authority, accounts, rooms, ownership));
        Self { directory, fingerprint, root_der, clock: Arc::new(AtomicU64::new(wall_ms())), person, device }
    }

    fn data(&self) -> PathBuf {
        self.directory.0.join("server")
    }

    fn run(&self, features: u32) -> Running {
        let state = LabInstallation::open(&self.data(), self.fingerprint, wall_ms()).unwrap();
        start(state, &self.clock, features)
    }

    /// The folder of the app on Alice's computer, which holds her enrolled device for this server.
    fn app_folder(&self, running: &Running) -> PathBuf {
        let folder = self.directory.0.join("app");
        let store = DeviceStore::open(&folder).unwrap();
        let fingerprint = RootFingerprint::from_der(&self.root_der);
        let endpoint = ServerEndpoint::new(&running.address.to_string(), "localhost", fingerprint, &self.root_der).unwrap();
        let device = &self.device;
        let record = StoredDevice::with_software_key(endpoint, device.leaf.clone(), device.issuer.clone(), device.key.serialize_der()).unwrap();
        store.save("default", &record).unwrap();
        fs::write(folder.join(PLAIN_RECORD_SETTING), "").unwrap();
        folder
    }
}

struct App {
    controller: Controller,
    waiting: VecDeque<Update>,
}

impl App {
    fn start(folder: PathBuf) -> Self {
        let config =
            WorkerConfig { poll_interval: Duration::from_millis(50), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
        let join = Box::new(|_link: &str| Err("not used".to_owned()));
        let (controller, _) = Controller::start_with_vault(Some(folder), MemoryVault::new().opener(), join, Arc::new(|| {}), config);
        Self { controller, waiting: VecDeque::new() }
    }

    /// Alice signs in; every update up to the one that says so, in order.
    fn sign_in(&mut self, fixture: &Fixture, running: &Running) -> Vec<Update> {
        running.advance(STEP_MS);
        let code = Zeroizing::new(fixture.person.code_at(clock_now(&running.clock)));
        self.controller.act(Action::SignIn { email: fixture.person.email.to_owned(), password: Zeroizing::new(PASSWORD.to_owned()), code });
        self.until(|update| matches!(update, Update::SignedIn { .. }))
    }

    /// Poll until an update that is what `want` says; everything seen up to it. What came after it is left for the next call.
    fn until(&mut self, want: impl Fn(&Update) -> bool) -> Vec<Update> {
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            self.waiting.extend(self.controller.poll());
            while let Some(update) = self.waiting.pop_front() {
                let found = want(&update);
                seen.push(update);
                if found {
                    return seen;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out; saw {seen:?}");
    }
}

const FEATURES: u32 = FEATURE_LIST_ROOMS | FEATURE_RENEWAL;

/// What the app says of this device's access, in order.
fn said(updates: &[Update]) -> Vec<Option<AccessEnds>> {
    updates.iter().filter_map(|update| if let Update::Access(ends) = update { Some(*ends) } else { None }).collect()
}

/// The next thing it says.
fn next(app: &mut App) -> Option<AccessEnds> {
    said(&app.until(|update| matches!(update, Update::Access(_))))[0]
}

#[test]
fn an_app_that_is_signed_out_says_so_in_time_and_signing_in_ends_it() {
    let fixture = Fixture::new(80);
    let running = fixture.run(FEATURES);
    let folder = fixture.app_folder(&running);
    let mut app = App::start(folder.clone());
    let before = next(&mut app);
    assert!(matches!(before, Some(AccessEnds::In { days: 1..=10, renewable: true })), "{before:?}");
    // Signed in, the app renews the certificate, and there is nothing left to say, now or at the next start.
    app.sign_in(&fixture, &running);
    assert_eq!(next(&mut app), None);
    // It then reopens its session with the new certificate.
    app.until(|update| matches!(update, Update::SignedIn { .. }));
    drop(app);
    let mut app = App::start(folder);
    assert_eq!(said(&app.until(|update| matches!(update, Update::SignedIn { .. }))), []);
    drop(app);
    running.stop();
}

#[test]
fn the_app_says_when_renewing_does_not_work_and_when_it_is_too_late() {
    // This server renews no certificates.
    let fixture = Fixture::new(80);
    let running = fixture.run(FEATURE_LIST_ROOMS);
    let mut app = App::start(fixture.app_folder(&running));
    assert!(matches!(next(&mut app), Some(AccessEnds::In { renewable: true, .. })), "nothing was tried yet");
    app.sign_in(&fixture, &running);
    let after = next(&mut app);
    assert!(matches!(after, Some(AccessEnds::In { renewable: false, .. })), "{after:?}");
    drop(app);
    running.stop();

    let fixture = Fixture::new(91);
    let running = fixture.run(FEATURES);
    let mut app = App::start(fixture.app_folder(&running));
    assert_eq!(next(&mut app), Some(AccessEnds::Over));
    drop(app);
    running.stop();
}

#[test]
fn the_message_counts_down_the_last_two_weeks() {
    const DAY: i64 = 24 * 60 * 60;
    let runs_out = 1_000 * DAY;
    let days = |left: i64| match access_ends(runs_out, true, runs_out - left) {
        Some(AccessEnds::In { days, .. }) => Some(days),
        _ => None,
    };
    assert_eq!(days(30 * DAY), None, "the app is only just renewing it");
    assert_eq!((days(14 * DAY), days(14 * DAY - 1)), (None, Some(13)));
    assert_eq!((days(DAY), days(DAY - 1), days(0)), (Some(1), Some(0), Some(0)));
    assert_eq!(access_ends(runs_out, true, runs_out + 1), Some(AccessEnds::Over));
}
