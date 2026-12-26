//! T413b: the app asks its server whether there is a newer version of itself, and when its own is no longer accepted
//! the window shows that before the chat is there to use. Real parts: the network server with its `apps.toml`, TLS with
//! the enrolled device's own key, sign-in, the app's controller and connection worker, and the window's state (drawn in
//! `crates/desktop-ui/tests/t413b_update_gate_window.rs`).
//! Synthetic fixture provenance: CrewCraft's own T413a fixture. This includes real Argon2, certificate issuance and
//! network setup, so the case may exceed one second (testing standard F5).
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

use crewcraft::app::{Controller, PLAIN_RECORD_SETTING};
use crewcraft::device::StoredDevice;
use crewcraft::device_store::DeviceStore;
use crewcraft::key_vault::MemoryVault;
use crewcraft::server_endpoint::ServerEndpoint;
use crewcraft::worker::WorkerConfig;
use crewcraft_bootstrap::Environment;
use crewcraft_desktop_ui::{Action, NewerApp, Update, Window};
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_pki::Claims;
use crewcraft_proto::handshake::ServerSide;
use crewcraft_proto::request::{FEATURE_APP_UPDATE, FEATURE_LIST_ROOMS};
use crewcraft_server::app_releases::{APPS_FILE, AppReleases};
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
        let path = std::env::temp_dir().join(format!("crewcraft-t413b-{}-{nonce}", std::process::id()));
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

struct Fixture {
    directory: Scratch,
    fingerprint: [u8; 32],
    root_der: Vec<u8>,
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
        rooms.create_room(ALICE, "Project").unwrap();
        drop((authority, accounts, rooms, ownership));
        Self { directory, fingerprint, root_der, clock: Arc::new(AtomicU64::new(wall_ms())), person, device }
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

/// The app: its controller, the window it draws, and the pages it opened.
struct App {
    controller: Controller,
    window: Window,
    pages: Arc<Mutex<Vec<String>>>,
}

impl App {
    fn start(folder: PathBuf, version: Option<&str>) -> Self {
        let config =
            WorkerConfig { poll_interval: Duration::from_millis(50), first_retry: Duration::from_millis(50), max_retry: Duration::from_millis(200) };
        let join = Box::new(|_link: &str| Err("not used".to_owned()));
        let (mut controller, updates) = Controller::start_as(version, Some(folder), MemoryVault::new().opener(), join, Arc::new(|| {}), config);
        let pages = Arc::new(Mutex::new(Vec::new()));
        let opened = pages.clone();
        controller.set_browser(Arc::new(move |url| {
            opened.lock().unwrap().push(url.to_owned());
            if url.ends_with("nowhere") { Err(io::Error::other("no browser")) } else { Ok(()) }
        }));
        let mut app = Self { controller, window: Window::new(), pages };
        app.take(updates);
        app
    }

    fn take(&mut self, updates: Vec<Update>) {
        updates.into_iter().for_each(|update| self.window.apply(update));
    }

    fn act(&mut self, action: Action) {
        let updates = self.controller.act(action);
        self.take(updates);
    }

    /// Alice signs in; every update up to the one that says so, in order.
    fn sign_in(&mut self, fixture: &Fixture, running: &Running) -> Vec<Update> {
        running.advance(STEP_MS);
        let code = Zeroizing::new(fixture.person.code_at(clock_now(&running.clock)));
        self.act(Action::SignIn { email: fixture.person.email.to_owned(), password: Zeroizing::new(PASSWORD.to_owned()), code });
        self.until(|update| matches!(update, Update::SignedIn { .. }))
    }

    /// Poll until an update that is what `want` says; everything seen up to it.
    fn until(&mut self, want: impl Fn(&Update) -> bool) -> Vec<Update> {
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        while Instant::now() < deadline {
            for update in self.controller.poll() {
                let found = want(&update);
                seen.push(update.clone());
                self.window.apply(update);
                if found {
                    return seen;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out; saw {seen:?}");
    }
}

const FEATURES: u32 = FEATURE_LIST_ROOMS | FEATURE_APP_UPDATE;
const LINK: &str = "https://example.org/crewcraft";

fn versions(updates: &[Update]) -> Vec<Option<NewerApp>> {
    updates.iter().filter_map(|update| if let Update::AppVersion(newer) = update { Some(newer.clone()) } else { None }).collect()
}

#[test]
fn the_app_asks_by_itself_and_shows_the_gate_before_the_chat() {
    let fixture = Fixture::new();
    let platform = std::env::consts::OS;
    fixture.write_apps(&format!("[{platform}]\nnewest = \"2026.12.26\"\nrequired = \"2026.12.20\"\nget = \"{LINK}\"\n"));
    let running = fixture.run(FEATURES);
    let folder = fixture.app_folder(&running);

    // An app from before the oldest accepted version learns it before the chat is there to use.
    let mut app = App::start(folder.clone(), Some("2026.12.1"));
    let newer = NewerApp { current: "2026.12.1".into(), newest: "2026.12.26".into(), required: true, link: LINK.into() };
    assert_eq!(versions(&app.sign_in(&fixture, &running)), [Some(newer)]);
    assert!(app.window.must_update());
    // Its button opens the page the server names. One that does not open is named, so it can be typed elsewhere.
    app.act(Action::GetApp { link: LINK.into() });
    assert_eq!(*app.pages.lock().unwrap(), [LINK]);
    let failed = app.controller.act(Action::GetApp { link: "https://example.org/nowhere".into() });
    assert!(matches!(failed.as_slice(), [Update::Failed(text)] if text.contains("https://example.org/nowhere")), "{failed:?}");
    drop(app);

    // The newest version is told that there is nothing newer, and the chat is there.
    let mut app = App::start(folder.clone(), Some("2026.12.26"));
    let seen = app.until(|update| matches!(update, Update::SignedIn { .. }));
    assert_eq!(versions(&seen), [None]);
    assert!(!app.window.must_update());
    // Each new session asks at once, whatever the last one was told a moment ago.
    fixture.write_apps(&format!("[{platform}]\nnewest = \"2026.12.27\"\n"));
    app.act(Action::SignOut);
    app.until(|update| matches!(update, Update::SignedOut));
    let newer = NewerApp { current: "2026.12.26".into(), newest: "2026.12.27".into(), required: false, link: String::new() };
    assert_eq!(versions(&app.sign_in(&fixture, &running)), [Some(newer)]);
    assert!(!app.window.must_update());
    drop(app);

    // A build that was not released has no version. It asks nothing, and nobody building the app is locked out.
    let mut app = App::start(folder, None);
    let seen = app.until(|update| matches!(update, Update::SignedIn { .. }));
    assert_eq!(versions(&seen), []);
    drop(app);
    running.stop();
}

#[test]
fn a_server_that_cannot_say_leaves_the_app_open() {
    let fixture = Fixture::new();
    let running = fixture.run(FEATURE_LIST_ROOMS);
    let mut app = App::start(fixture.app_folder(&running), Some("2026.12.1"));
    assert_eq!(versions(&app.sign_in(&fixture, &running)), []);
    assert!(!app.window.must_update());
    drop(app);
    running.stop();
}
